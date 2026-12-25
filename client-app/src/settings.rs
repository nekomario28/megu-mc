// SPDX-License-Identifier: LGPL-3.0-or-later
//! Player-facing graphics settings for the native megu client.
//!
//! Design rule (low cognitive load): optimizations with zero player-visible
//! downside are ALWAYS ON under the hood and deliberately have no toggle —
//! see [`BuiltInOptimizations`]. This module only exposes settings that
//! genuinely change what the player sees or that trade something off:
//! preset, view distance, distant horizon LOD, clouds, particles, smooth
//! lighting, entity shadows, FOV, VSync, an FPS cap, and the GPU backend
//! preference.
//!
//! Persistence is human-readable TOML (`megu-client.toml`) plus a
//! [`ClientSettings::import_vanilla_options_txt`] helper so players migrating
//! from the official launcher keep their FOV, render distance, clouds,
//! particles, and VSync automatically. Pure std Rust; zero dependencies.

use std::collections::BTreeMap;
use std::path::Path;

use megu_client_mesh::RenderBackendPreference;
use megu_core::hash::fnv1a64;

use crate::crash_reporter::{CrashSubmitPolicy, parse_report_url};

use crate::audio_qol::{
    DEFAULT_MAX_CONCURRENT_SAME_SOUND, DEFAULT_ZOOM_DIVISOR, MAX_CHAT_HISTORY_LINES,
    MAX_MAX_CONCURRENT_SAME_SOUND, MAX_TOOL_WARN_PERCENT, MAX_VOLUME_CAP, MAX_ZOOM_DIVISOR,
    MIN_CHAT_HISTORY_LINES, MIN_MAX_CONCURRENT_SAME_SOUND, MIN_ZOOM_DIVISOR,
};
use crate::lod::LodConfig;

/// Minimum render distance selectable in the UI (chunks).
pub const MIN_VIEW_DISTANCE: u8 = 6;
/// Maximum render distance selectable in the UI (chunks).
pub const MAX_VIEW_DISTANCE: u8 = 32;
/// Default render distance for a fresh profile (chunks).
pub const DEFAULT_VIEW_DISTANCE: u8 = 12;
/// Minimum field of view (degrees).
pub const MIN_FOV: u8 = 30;
/// Maximum field of view (degrees).
pub const MAX_FOV: u8 = 110;
/// Default field of view (degrees).
pub const DEFAULT_FOV: u8 = 70;
pub const MIN_MAX_FPS: u32 = 10;
pub const MAX_MAX_FPS: u32 = 2000;
/// Sentinel stored in `max_fps` when pacing is matched to the OS monitor refresh rate.
pub const MAX_FPS_MATCH_MONITOR: u32 = u32::MAX;
pub const VANILLA_OPTIONS_UNLIMITED_FPS: i64 = 260;
/// Canonical Vanilla 1.21.1 manual stops (`10..=250`, step 10), Match Monitor, and Unlimited.
pub const FPS_SLIDER_PRESETS: &[Option<u32>] = &[
    Some(10), Some(20), Some(30), Some(40), Some(50),
    Some(60), Some(70), Some(80), Some(90), Some(100),
    Some(110), Some(120), Some(130), Some(140), Some(150),
    Some(160), Some(170), Some(180), Some(190), Some(200),
    Some(210), Some(220), Some(230), Some(240), Some(250),
    Some(MAX_FPS_MATCH_MONITOR), None,
];
/// Default frame-rate cap while the window is unfocused (frames/second).
pub const DEFAULT_BACKGROUND_FPS_LIMIT: u16 = 15;
/// Maximum selectable background FPS cap; `0` disables background throttling.
pub const MAX_BACKGROUND_FPS: u16 = 240;
/// Distant-horizon radius in chunks for [`DistantHorizon::Medium`].
pub const DISTANT_HORIZON_MEDIUM_CHUNKS: i32 = 64;
/// Distant-horizon radius in chunks for [`DistantHorizon::Far`].
pub const DISTANT_HORIZON_FAR_CHUNKS: i32 = 128;
/// LOD summary memory budget shared by every distant-horizon level.
const LOD_MEMORY_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Default filename for [`ClientSettings::to_toml`] output.
pub const SETTINGS_FILE_NAME: &str = "megu-client.toml";
/// Default `qol.max_volume_cap` for a fresh profile: `1.0`, i.e. unity
/// gain with the limiter off — exactly what vanilla 1.21.1 does. Dialing
/// the cap below `1.0` turns limiting on for stacked loud sounds (thunder,
/// Wither spawn, explosions) without ever touching a player who never
/// asked for one.
pub const DEFAULT_MAX_VOLUME_CAP: f32 = 1.0;

/// Stable physical key names used by the window's rebindable controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyBindings {
    pub forward: String,
    pub back: String,
    pub left: String,
    pub right: String,
    pub jump: String,
    pub sneak: String,
    pub sprint: String,
    pub inventory: String,
    pub drop: String,
    pub swap_offhand: String,
    pub chat: String,
    pub command: String,
    pub zoom: String,
    pub camera_toggle: String,
    pub fullscreen: String,
    pub advancements: String,
    pub sort_inventory: String,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            forward: "KeyW".into(),
            back: "KeyS".into(),
            left: "KeyA".into(),
            right: "KeyD".into(),
            jump: "Space".into(),
            sneak: "ShiftLeft".into(),
            sprint: "ControlLeft".into(),
            inventory: "KeyE".into(),
            drop: "KeyQ".into(),
            swap_offhand: "KeyF".into(),
            chat: "KeyT".into(),
            command: "Slash".into(),
            zoom: "KeyC".into(),
            camera_toggle: "F5".into(),
            fullscreen: "F11".into(),
            advancements: "KeyL".into(),
            sort_inventory: "KeyR".into(),
        }
    }
}

macro_rules! define_key_binding_accessors {
    ($(($key:literal, $canonical:literal, $field:ident),)+) => {
        impl KeyBindings {
            fn field_mut(&mut self, key: &str) -> Option<(&mut String, &'static str)> {
                $(
                    if key == $key {
                        return Some((&mut self.$field, $canonical));
                    }
                )+
                None
            }

            fn copy_field(&mut self, other: &Self, key: &str) -> bool {
                $(
                    if key == $canonical {
                        self.$field = other.$field.clone();
                        return true;
                    }
                )+
                false
            }

            /// The bound input of the canonical field slot (`"keys.forward"`).
            fn field_ref(&self, canonical: &str) -> Option<&str> {
                $(
                    if canonical == $canonical {
                        return Some(self.$field.as_str());
                    }
                )+
                None
            }

            /// Overwrite the canonical field slot; `false` when the slot does
            /// not exist.
            fn set_canonical(&mut self, canonical: &str, value: &str) -> bool {
                $(
                    if canonical == $canonical {
                        self.$field = value.to_owned();
                        return true;
                    }
                )+
                false
            }
        }
    };
}

define_key_binding_accessors! {
    ("forward", "keys.forward", forward),
    ("back", "keys.back", back),
    ("left", "keys.left", left),
    ("right", "keys.right", right),
    ("jump", "keys.jump", jump),
    ("sneak", "keys.sneak", sneak),
    ("sprint", "keys.sprint", sprint),
    ("inventory", "keys.inventory", inventory),
    ("drop", "keys.drop", drop),
    ("swap_offhand", "keys.swap_offhand", swap_offhand),
    ("chat", "keys.chat", chat),
    ("command", "keys.command", command),
    ("zoom", "keys.zoom", zoom),
    ("camera_toggle", "keys.camera_toggle", camera_toggle),
    ("fullscreen", "keys.fullscreen", fullscreen),
    ("advancements", "keys.advancements", advancements),
    ("sort_inventory", "keys.sort_inventory", sort_inventory),
}

// ---------------------------------------------------------------------------
// Generic rebindable input model
// ---------------------------------------------------------------------------

/// Canonical spelling of an input that is deliberately bound to nothing.
/// Vanilla's `options.txt` spelling of the same state is
/// `key.keyboard.unknown`.
pub const UNBOUND_INPUT: &str = "Unbound";

/// Physical device family behind a canonical input name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InputKind {
    /// Keyboard key (a GLFW key code is known for it).
    Keyboard,
    /// Mouse button (`MouseLeft`/`MouseRight`/`MouseMiddle`/`Mouse4`...).
    MouseButton,
    /// Deliberately bound to nothing — never dispatches, never conflicts.
    Unbound,
}

/// Input domain an action fires in — vanilla's `KeyMapping` conflict
/// context, spelled the way NeoForge's `IKeyConflictContext` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyContext {
    /// Fires while the world owns input.
    InGame,
    /// Fires while a GUI screen owns input.
    Gui,
    /// Fires in both domains.
    Universal,
}

impl KeyContext {
    /// Lowercase token used by settings files and mod metadata.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InGame => "in_game",
            Self::Gui => "gui",
            Self::Universal => "universal",
        }
    }

    /// Parse a lowercase-or-mixed-case context token; `None` when unknown.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "in_game" | "ingame" => Some(Self::InGame),
            "gui" => Some(Self::Gui),
            "universal" | "in_game_gui" => Some(Self::Universal),
            _ => None,
        }
    }

    /// Whether an action bound in `self` also fires in `other`'s domain, so
    /// the two bindings really compete for the same physical input.
    pub const fn overlaps(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Universal, _)
                | (_, Self::Universal)
                | (Self::InGame, Self::InGame)
                | (Self::Gui, Self::Gui)
        )
    }
}

/// Named keyboard inputs: canonical input name (the `winit::keyboard::KeyCode`
/// `Debug` spelling the window host stores), GLFW 3.3 key code, and the
/// vanilla `options.txt`/`InputConstants` token for the same key.
///
/// This is a platform naming contract, not extracted game content: GLFW's key
/// numbering is a frozen ABI (`glfw3.h`), and `InputConstants`' token spelling
/// is its own hand-written table, so neither can be read out of a jar. The
/// regular series (letters, digits, `F1..=F25`) is derived arithmetically in
/// [`input_name_series`] instead of being listed here.
const NAMED_INPUTS: &[(&str, i32, &str)] = &[
    ("Space", 32, "key.keyboard.space"),
    ("Quote", 39, "key.keyboard.apostrophe"),
    ("Comma", 44, "key.keyboard.comma"),
    ("Minus", 45, "key.keyboard.minus"),
    ("Period", 46, "key.keyboard.period"),
    ("Slash", 47, "key.keyboard.slash"),
    ("Semicolon", 59, "key.keyboard.semicolon"),
    ("Equal", 61, "key.keyboard.equal"),
    ("BracketLeft", 91, "key.keyboard.left.bracket"),
    ("Backslash", 92, "key.keyboard.backslash"),
    ("BracketRight", 93, "key.keyboard.right.bracket"),
    ("Backquote", 96, "key.keyboard.grave.accent"),
    ("Escape", 256, "key.keyboard.escape"),
    ("Enter", 257, "key.keyboard.enter"),
    ("Tab", 258, "key.keyboard.tab"),
    ("Backspace", 259, "key.keyboard.backspace"),
    ("Insert", 260, "key.keyboard.insert"),
    ("Delete", 261, "key.keyboard.delete"),
    ("ArrowRight", 262, "key.keyboard.right"),
    ("ArrowLeft", 263, "key.keyboard.left"),
    ("ArrowDown", 264, "key.keyboard.down"),
    ("ArrowUp", 265, "key.keyboard.up"),
    ("PageUp", 266, "key.keyboard.page.up"),
    ("PageDown", 267, "key.keyboard.page.down"),
    ("Home", 268, "key.keyboard.home"),
    ("End", 269, "key.keyboard.end"),
    ("CapsLock", 280, "key.keyboard.caps.lock"),
    ("ScrollLock", 281, "key.keyboard.scroll.lock"),
    ("NumLock", 282, "key.keyboard.num.lock"),
    ("PrintScreen", 283, "key.keyboard.print.screen"),
    ("Pause", 284, "key.keyboard.pause"),
    ("ContextMenu", 348, "key.keyboard.menu"),
    ("Numpad0", 320, "key.keyboard.keypad.0"),
    ("Numpad1", 321, "key.keyboard.keypad.1"),
    ("Numpad2", 322, "key.keyboard.keypad.2"),
    ("Numpad3", 323, "key.keyboard.keypad.3"),
    ("Numpad4", 324, "key.keyboard.keypad.4"),
    ("Numpad5", 325, "key.keyboard.keypad.5"),
    ("Numpad6", 326, "key.keyboard.keypad.6"),
    ("Numpad7", 327, "key.keyboard.keypad.7"),
    ("Numpad8", 328, "key.keyboard.keypad.8"),
    ("Numpad9", 329, "key.keyboard.keypad.9"),
    ("NumpadDecimal", 330, "key.keyboard.keypad.decimal"),
    ("NumpadDivide", 331, "key.keyboard.keypad.divide"),
    ("NumpadMultiply", 332, "key.keyboard.keypad.multiply"),
    ("NumpadSubtract", 333, "key.keyboard.keypad.subtract"),
    ("NumpadAdd", 334, "key.keyboard.keypad.add"),
    ("NumpadEnter", 335, "key.keyboard.keypad.enter"),
    ("NumpadEqual", 336, "key.keyboard.keypad.equal"),
    ("ShiftLeft", 340, "key.keyboard.left.shift"),
    ("ControlLeft", 341, "key.keyboard.left.control"),
    ("AltLeft", 342, "key.keyboard.left.alt"),
    ("SuperLeft", 343, "key.keyboard.left.super"),
    ("ShiftRight", 344, "key.keyboard.right.shift"),
    ("ControlRight", 345, "key.keyboard.right.control"),
    ("AltRight", 346, "key.keyboard.right.alt"),
    ("SuperRight", 347, "key.keyboard.right.super"),
];

/// Mouse buttons: canonical input name and its `options.txt` token.
const MOUSE_INPUTS: &[(&str, &str)] = &[
    ("MouseLeft", "key.mouse.left"),
    ("MouseRight", "key.mouse.right"),
    ("MouseMiddle", "key.mouse.middle"),
    ("Mouse4", "key.mouse.4"),
    ("Mouse5", "key.mouse.5"),
];

/// The regular keyboard series as `(canonical name, GLFW code, options token)`
/// derived from the code alone, so letters, digits and function keys never
/// need hand-written rows. `None` for a code outside every series.
fn input_name_series(code: i32) -> Option<(String, String)> {
    // GLFW_KEY_A..=GLFW_KEY_Z
    if (65..=90).contains(&code) {
        let letter = char::from(u8::try_from(code).ok()?);
        let lower = letter.to_ascii_lowercase();
        return Some((format!("Key{letter}"), format!("key.keyboard.{lower}")));
    }
    // GLFW_KEY_0..=GLFW_KEY_9
    if (48..=57).contains(&code) {
        let digit = char::from(u8::try_from(code).ok()?);
        return Some((format!("Digit{digit}"), format!("key.keyboard.{digit}")));
    }
    // GLFW_KEY_F1..=GLFW_KEY_F25
    if (290..=314).contains(&code) {
        let number = code - 289;
        return Some((format!("F{number}"), format!("key.keyboard.f{number}")));
    }
    None
}

/// Parse the canonical-name shapes [`input_name_series`] generates, so a
/// hand-edited or lowercase settings value normalizes back to the same name.
fn input_name_from_series_name(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    if lower.len() == 1 {
        let ch = lower.as_bytes()[0];
        if ch.is_ascii_alphabetic() {
            return Some(format!("Key{}", (ch as char).to_ascii_uppercase()));
        }
        if ch.is_ascii_digit() {
            return Some(format!("Digit{}", ch as char));
        }
    }
    if let Some(rest) = lower.strip_prefix("key") {
        if rest.len() == 1 && rest.chars().all(|c| c.is_ascii_alphabetic()) {
            return Some(format!("Key{}", rest.to_ascii_uppercase()));
        }
    }
    if let Some(rest) = lower.strip_prefix("digit") {
        if rest.len() == 1 && rest.chars().all(|c| c.is_ascii_digit()) {
            return Some(format!("Digit{rest}"));
        }
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(number) = rest.parse::<i32>() {
            if (1..=25).contains(&number) && rest.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!("F{number}"));
            }
        }
    }
    None
}

/// GLFW key code → canonical input name; [`UNBOUND_INPUT`] for a code with no
/// name, which is exactly vanilla's `InputConstants.UNKNOWN` behavior.
pub fn glfw_keycode_to_input_name(code: i32) -> String {
    if let Some((name, _)) = input_name_series(code) {
        return name;
    }
    for (name, key, _) in NAMED_INPUTS {
        if *key == code {
            return (*name).to_owned();
        }
    }
    UNBOUND_INPUT.to_owned()
}

/// Canonical input name → GLFW key code, or `None` for an unbound/mouse/
/// unknown name. `KeyW`, `key.keyboard.w` and `w` all resolve to
/// `GLFW_KEY_W`.
pub fn input_name_to_glfw_code(name: &str) -> Option<i32> {
    let canonical = normalize_input_name(name);
    for (table_name, key, _) in NAMED_INPUTS {
        if *table_name == canonical {
            return Some(*key);
        }
    }
    (48..=57)
        .chain(65..=90)
        .chain(290..=314)
        .find(|&code| input_name_series(code).is_some_and(|(series, _)| series == canonical))
}

/// Vanilla `options.txt`/`InputConstants` token for a canonical input name.
pub fn input_name_options_token(name: &str) -> Option<String> {
    let canonical = normalize_input_name(name);
    if canonical == UNBOUND_INPUT {
        return Some("key.keyboard.unknown".to_owned());
    }
    for (table_name, token) in MOUSE_INPUTS {
        if *table_name == canonical {
            return Some((*token).to_owned());
        }
    }
    for (table_name, _, token) in NAMED_INPUTS {
        if *table_name == canonical {
            return Some((*token).to_owned());
        }
    }
    for code in (48..=57).chain(65..=90).chain(290..=314) {
        if let Some((series, token)) = input_name_series(code) {
            if series == canonical {
                return Some(token);
            }
        }
    }
    None
}

/// Resolve one `InputConstants` token body (`"keyboard.w"`, `"mouse.left"`,
/// `"keyboard.unknown"`) to a canonical input name. `None` for a token this
/// client's input space cannot express — vanilla's own `byName` lookup fails
/// the same way.
fn options_token_input_name(token: &str) -> Option<String> {
    if let Some(rest) = token.strip_prefix("keyboard.") {
        if rest == "unknown" {
            return Some(UNBOUND_INPUT.to_owned());
        }
        for (name, _, table_token) in NAMED_INPUTS {
            if table_token.strip_prefix("key.keyboard.") == Some(rest) {
                return Some((*name).to_owned());
            }
        }
        return input_name_from_series_name(rest);
    }
    if let Some(rest) = token.strip_prefix("mouse.") {
        for (name, table_token) in MOUSE_INPUTS {
            if table_token.strip_prefix("key.mouse.") == Some(rest) {
                return Some((*name).to_owned());
            }
        }
        return None;
    }
    None
}

/// `options.txt` value → canonical input name. `key.keyboard.w` becomes
/// `KeyW`, `key.mouse.left` becomes `MouseLeft`, `key.keyboard.unknown`
/// becomes [`UNBOUND_INPUT`]. Values that are not `key.*` tokens are read as
/// input names, so hand-edited files keep working.
pub fn options_txt_key_to_input_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return UNBOUND_INPUT.to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("key.") {
        return options_token_input_name(rest).unwrap_or_else(|| UNBOUND_INPUT.to_owned());
    }
    normalize_input_name(trimmed)
}

/// The single canonical spelling of an input name. Empty, `none`, `-` and
/// `key.keyboard.unknown` all mean [`UNBOUND_INPUT`]; `key.*` tokens are
/// translated; known names are case-canonicalized. A name this client does
/// not know is preserved verbatim — dropping it would silently unbind a key
/// the host reported with a spelling this table has not learned yet.
pub fn normalize_input_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() || trimmed == "-" {
        return UNBOUND_INPUT.to_owned();
    }
    if trimmed.eq_ignore_ascii_case(UNBOUND_INPUT)
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("key.keyboard.unknown")
    {
        return UNBOUND_INPUT.to_owned();
    }
    if trimmed.to_ascii_lowercase().starts_with("key.") {
        return options_txt_key_to_input_name(trimmed);
    }
    for (name, _) in MOUSE_INPUTS {
        if name.eq_ignore_ascii_case(trimmed) {
            return (*name).to_owned();
        }
    }
    for (name, _, _) in NAMED_INPUTS {
        if name.eq_ignore_ascii_case(trimmed) {
            return (*name).to_owned();
        }
    }
    if let Some(name) = input_name_from_series_name(trimmed) {
        return name;
    }
    // A lone character is the key itself: `w` → `KeyW`, `1` → `Digit1`.
    let mut chars = trimmed.chars();
    if let (Some(character), None) = (chars.next(), chars.next()) {
        if character.is_ascii_alphabetic() {
            return format!("Key{}", character.to_ascii_uppercase());
        }
        if character.is_ascii_digit() {
            return format!("Digit{character}");
        }
    }
    trimmed.to_owned()
}

/// Whether `raw` names an input that is deliberately bound to nothing.
pub fn is_unbound_input_name(raw: &str) -> bool {
    normalize_input_name(raw) == UNBOUND_INPUT
}

/// One physical input an action can be bound to: a keyboard key, a mouse
/// button, or [`UNBOUND_INPUT`]. Construction always normalizes, so two
/// bindings for the same physical input compare equal regardless of how the
/// settings file, `options.txt`, or the window host spelled it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InputBinding {
    name: String,
}

impl InputBinding {
    /// Normalize `raw` into a binding.
    pub fn parse(raw: &str) -> Self {
        Self {
            name: normalize_input_name(raw),
        }
    }

    /// The binding that deliberately dispatches nothing.
    pub fn unbound() -> Self {
        Self {
            name: UNBOUND_INPUT.to_owned(),
        }
    }

    /// Build a binding from a GLFW key code (`InputConstants.UNKNOWN` is
    /// unbound).
    pub fn from_glfw_code(code: i32) -> Self {
        Self {
            name: glfw_keycode_to_input_name(code),
        }
    }

    /// Canonical input name.
    pub fn as_str(&self) -> &str {
        &self.name
    }

    /// `false` only for [`UNBOUND_INPUT`]; every other name is a real binding
    /// even when this client has not learned its GLFW code yet.
    pub fn is_bound(&self) -> bool {
        self.name != UNBOUND_INPUT
    }

    /// Device family of the binding.
    pub fn kind(&self) -> InputKind {
        if !self.is_bound() {
            return InputKind::Unbound;
        }
        if self.name.starts_with("Mouse") {
            return InputKind::MouseButton;
        }
        InputKind::Keyboard
    }

    /// GLFW key code, when this is a keyboard key this client can address.
    pub fn glfw_code(&self) -> Option<i32> {
        input_name_to_glfw_code(&self.name)
    }

    /// Vanilla `options.txt` token (`key.keyboard.w`, `key.mouse.left`,
    /// `key.keyboard.unknown`). An input this client cannot address keeps its
    /// own name so the file still round-trips through our parser.
    pub fn options_token(&self) -> String {
        input_name_options_token(&self.name).unwrap_or_else(|| self.name.clone())
    }
}

impl From<&str> for InputBinding {
    fn from(raw: &str) -> Self {
        Self::parse(raw)
    }
}

impl std::fmt::Display for InputBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

/// Vanilla's `key.categories.*` grouping, plus the Megu-only category that
/// owns this client's extension bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyCategory {
    Movement,
    Gameplay,
    Inventory,
    Multiplayer,
    /// `key.categories.misc`
    Misc,
    Spectator,
    /// This client's own extension bindings (zoom, inventory sort).
    Megu,
}

impl KeyCategory {
    /// Canonical `key.categories.*` translation key.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Movement => "key.categories.movement",
            Self::Gameplay => "key.categories.gameplay",
            Self::Inventory => "key.categories.inventory",
            Self::Multiplayer => "key.categories.multiplayer",
            Self::Misc => "key.categories.misc",
            Self::Spectator => "key.categories.spectator",
            Self::Megu => "key.categories.megu",
        }
    }
}

/// Every rebindable vanilla 1.21.1 action this client knows, plus its own
/// extension bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VanillaAction {
    Forward,
    Back,
    Left,
    Right,
    Jump,
    Sneak,
    Sprint,
    Attack,
    UseItem,
    PickBlock,
    Drop,
    SwapOffhand,
    Hotbar1,
    Hotbar2,
    Hotbar3,
    Hotbar4,
    Hotbar5,
    Hotbar6,
    Hotbar7,
    Hotbar8,
    Hotbar9,
    Inventory,
    Chat,
    Command,
    PlayerList,
    Advancements,
    Fullscreen,
    Screenshot,
    CameraToggle,
    SmoothCamera,
    SpectatorOutlines,
    Zoom,
    SortInventory,
}

/// One rebindable action row:
/// `(action, canonical id, legacy KeyBindings slot, category, context, default)`.
///
/// `default` is `Some` only for the actions newer than the `[keys]` settings
/// struct; the seventeen legacy rows resolve their default from
/// [`KeyBindings::default`], so each default has exactly one owner.
type VanillaKeybindRow = (
    VanillaAction,
    &'static str,
    Option<&'static str>,
    KeyCategory,
    KeyContext,
    Option<&'static str>,
);

/// The pinned 1.21.1 `KeyMapping` registrations, in display order.
///
/// DEBT(vanilla-keybind-extractor): these rows are hand-written vanilla
/// content because this lane may not touch the extractor pipeline. The
/// owning fact is `Minecraft`'s `KeyMapping` registration list in the pinned
/// 1.21.1 jar; `tools/vanilla_data/Extract.java` must emit
/// `assets/vanilla_keybinds_1211.json` (`{translation_key, glfw_code, type,
/// category}` per registration) and this table must be replaced by that
/// artifact. Until then `key.spectatorOutlines`/`key.smoothCamera` defaults
/// are recorded as unbound from the bytecode's `InputConstants.UNKNOWN`
/// operands, which the extractor is expected to confirm.
const VANILLA_KEYBINDS: &[VanillaKeybindRow] = &[
    (VanillaAction::Forward, "key.forward", Some("keys.forward"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Back, "key.back", Some("keys.back"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Left, "key.left", Some("keys.left"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Right, "key.right", Some("keys.right"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Jump, "key.jump", Some("keys.jump"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Sneak, "key.sneak", Some("keys.sneak"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Sprint, "key.sprint", Some("keys.sprint"), KeyCategory::Movement, KeyContext::InGame, None),
    (VanillaAction::Attack, "key.attack", None, KeyCategory::Gameplay, KeyContext::InGame, Some("MouseLeft")),
    (VanillaAction::UseItem, "key.use", None, KeyCategory::Gameplay, KeyContext::InGame, Some("MouseRight")),
    (VanillaAction::PickBlock, "key.pickItem", None, KeyCategory::Gameplay, KeyContext::InGame, Some("MouseMiddle")),
    (VanillaAction::Drop, "key.drop", Some("keys.drop"), KeyCategory::Gameplay, KeyContext::InGame, None),
    (VanillaAction::SwapOffhand, "key.swapOffhand", Some("keys.swap_offhand"), KeyCategory::Gameplay, KeyContext::InGame, None),
    (VanillaAction::Hotbar1, "key.hotbar.1", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit1")),
    (VanillaAction::Hotbar2, "key.hotbar.2", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit2")),
    (VanillaAction::Hotbar3, "key.hotbar.3", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit3")),
    (VanillaAction::Hotbar4, "key.hotbar.4", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit4")),
    (VanillaAction::Hotbar5, "key.hotbar.5", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit5")),
    (VanillaAction::Hotbar6, "key.hotbar.6", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit6")),
    (VanillaAction::Hotbar7, "key.hotbar.7", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit7")),
    (VanillaAction::Hotbar8, "key.hotbar.8", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit8")),
    (VanillaAction::Hotbar9, "key.hotbar.9", None, KeyCategory::Inventory, KeyContext::InGame, Some("Digit9")),
    (VanillaAction::Inventory, "key.inventory", Some("keys.inventory"), KeyCategory::Inventory, KeyContext::InGame, None),
    (VanillaAction::Chat, "key.chat", Some("keys.chat"), KeyCategory::Multiplayer, KeyContext::InGame, None),
    (VanillaAction::Command, "key.command", Some("keys.command"), KeyCategory::Multiplayer, KeyContext::InGame, None),
    (VanillaAction::PlayerList, "key.playerList", None, KeyCategory::Multiplayer, KeyContext::Gui, Some("Tab")),
    (VanillaAction::Advancements, "key.advancements", Some("keys.advancements"), KeyCategory::Misc, KeyContext::Gui, None),
    (VanillaAction::Fullscreen, "key.fullscreen", Some("keys.fullscreen"), KeyCategory::Misc, KeyContext::Universal, None),
    (VanillaAction::Screenshot, "key.screenshot", None, KeyCategory::Misc, KeyContext::Universal, Some("F2")),
    (VanillaAction::CameraToggle, "key.togglePerspective", Some("keys.camera_toggle"), KeyCategory::Misc, KeyContext::InGame, None),
    (VanillaAction::SmoothCamera, "key.smoothCamera", None, KeyCategory::Misc, KeyContext::InGame, Some(UNBOUND_INPUT)),
    (VanillaAction::SpectatorOutlines, "key.spectatorOutlines", None, KeyCategory::Spectator, KeyContext::InGame, Some(UNBOUND_INPUT)),
    (VanillaAction::Zoom, "key.zoom", Some("keys.zoom"), KeyCategory::Megu, KeyContext::InGame, None),
    (VanillaAction::SortInventory, "key.sort_inventory", Some("keys.sort_inventory"), KeyCategory::Megu, KeyContext::Gui, None),
];

impl VanillaAction {
    /// Every known action, in display order (category order then vanilla
    /// registration order).
    pub fn all() -> impl Iterator<Item = Self> {
        VANILLA_KEYBINDS.iter().map(|row| row.0)
    }

    fn row(self) -> &'static VanillaKeybindRow {
        VANILLA_KEYBINDS
            .iter()
            .find(|row| row.0 == self)
            .unwrap_or(&VANILLA_KEYBINDS[0])
    }

    /// Canonical `key.*` translation key (`key.forward`, `key.hotbar.1`).
    pub fn id(self) -> &'static str {
        self.row().1
    }

    /// The `KeyBindings` field slot that stores this action, if it predates
    /// the generic model.
    pub fn legacy_field(self) -> Option<&'static str> {
        self.row().2
    }

    /// `key.categories.*` grouping.
    pub fn category(self) -> KeyCategory {
        self.row().3
    }

    /// Input domain the action fires in.
    pub fn context(self) -> KeyContext {
        self.row().4
    }

    /// The action a `key.*` translation key names.
    pub fn from_id(id: &str) -> Option<Self> {
        let wanted = id.trim();
        VANILLA_KEYBINDS
            .iter()
            .find(|row| row.1 == wanted)
            .map(|row| row.0)
    }

    /// Default binding: the legacy `[keys]` default when one owns it.
    fn declared_default(self) -> Option<&'static str> {
        self.row().5
    }
}

/// One action a physical input dispatches, resolved from the live bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundAction {
    /// A vanilla (or Megu extension) action.
    Vanilla(VanillaAction),
    /// A mod `KeyMapping`, identified by its canonical translation key.
    Mod {
        /// `key.<modid>.<name>`.
        translation_key: String,
        /// Namespace segment of the translation key.
        mod_id: String,
    },
}

/// Namespace a `key.*` translation key belongs to: the second segment for a
/// mod key (`key.zzzmod.fly` → `zzzmod`), `minecraft` for a vanilla key, a
/// category key, or a key with no namespace segment at all.
pub fn mod_id_from_translation_key(translation_key: &str) -> String {
    let key = translation_key.trim();
    if VanillaAction::from_id(key).is_some() || key.starts_with("key.categories.") {
        return "minecraft".to_owned();
    }
    let Some(rest) = key.strip_prefix("key.") else {
        return "minecraft".to_owned();
    };
    match rest.split_once('.') {
        Some((namespace, name)) if !namespace.is_empty() && !name.is_empty() => namespace.to_owned(),
        _ => "minecraft".to_owned(),
    }
}

/// Named bundle of player-visible settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QualityPreset {
    Fast,
    Balanced,
    High,
    /// Maximum view distance plus the widest far-terrain horizon.
    Ultra,
    /// The player tuned at least one field away from a preset.
    Custom,
}

/// Far-plane/haze distance tier beyond the full-detail view distance.
///
/// TODO(W12-LOD): in the shipped GPU client this only widens the camera
/// far plane — no LOD geometry is drawn. Real LOD columns should come
/// from `client-port/src/lod.rs` `summarize_column` (the `LodManager`
/// below already stores summaries for stats); wire them into the
/// renderer before treating this as a true LOD control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistantHorizon {
    /// No extended far plane; the world ends at `view_distance`.
    Off,
    /// Extended far plane out to 64 chunks.
    Medium,
    /// Extended far plane out to 128 chunks.
    Far,
}

/// Cloud drawing mode, matching Vanilla semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudMode {
    Off,
    Fast,
    Fancy,
}

/// Particle emission level, matching Vanilla semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleLevel {
    Minimal,
    Decreased,
    All,
}

macro_rules! named_option {
    ($ty:ty, $default:expr, $($variant:ident => $name:literal),+ $(,)?) => {
        impl $ty {
            /// Lowercase TOML/options.txt token for this value.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(<$ty>::$variant => $name,)+
                }
            }

            /// Parse a lowercase-or-mixed-case token; `None` when unknown.
            pub fn parse(value: &str) -> Option<Self> {
                match value.to_ascii_lowercase().as_str() {
                    $($name => Some(<$ty>::$variant),)+
                    _ => None,
                }
            }
        }

        impl Default for $ty {
            fn default() -> Self {
                $default
            }
        }
    };
}

named_option!(QualityPreset, QualityPreset::Balanced,
    Fast => "fast", Balanced => "balanced", High => "high", Ultra => "ultra",
    Custom => "custom");
named_option!(DistantHorizon, DistantHorizon::Off,
    Off => "off", Medium => "medium", Far => "far");
named_option!(CloudMode, CloudMode::Fancy,
    Off => "off", Fast => "fast", Fancy => "fancy");
named_option!(ParticleLevel, ParticleLevel::All,
    Minimal => "minimal", Decreased => "decreased", All => "all");

/// Engine optimizations that are always compiled in and always enabled.
///
/// Every flag here is a zero-downside win, so none of them is exposed to the
/// player: the settings UI stays small and there is no confusing way to make
/// the game slower. This is also the coverage matrix behind the launcher's
/// built-in optimization catalog — every capability is an original
/// clean-room Rust implementation inside `client-port` / `client-app` /
/// `megu`; no third-party optimization-mod code, shaders, assets, or
/// logic is ever copied or linked (see
/// `specs/client-fork/ux-and-builtin-optimizations.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltInOptimizations {
    /// Graph occlusion culling: BFS over the inter-section visibility
    /// graph intersected with the camera frustum.
    pub graph_occlusion_culling: bool,
    /// Per-section directional face bucketing for backface culling.
    pub backface_bucket_culling: bool,
    /// One multi-draw submission per render region x facing bucket.
    pub multidraw_region_batching: bool,
    /// Frustum-ordered dirty-section rebuilds + incremental translucent
    /// re-sort gated on camera displacement.
    pub frustum_prioritized_rebuilds: bool,
    /// Compact `PalettedSection` storage.
    pub compact_palettes: bool,
    /// Deduplicated blockstate/model resources.
    pub deduplicated_resources: bool,
    /// Batched HUD text/icon submission.
    pub fast_hud_batching: bool,
    /// Frustum + occlusion entity culling.
    pub entity_culling: bool,
}

impl BuiltInOptimizations {
    /// The only configuration this struct ever takes at runtime.
    pub const ALL_ON: Self = Self {
        graph_occlusion_culling: true,
        backface_bucket_culling: true,
        multidraw_region_batching: true,
        frustum_prioritized_rebuilds: true,
        compact_palettes: true,
        deduplicated_resources: true,
        fast_hud_batching: true,
        entity_culling: true,
    };
}

/// Xaero's Minimap/WorldMap fair-play control signal: a server broadcasts
/// this to clients to lock cave-map mode and entity radar.
pub const XAERO_FAIR_PLAY_SIGNAL: &str = "§f§a§i§r§x§a§e§r§o";
/// Control signal restoring a client's default map-mod feature set.
pub const XAERO_RESET_SIGNAL: &str = "§r§e§s§e§t§x§a§e§r§o";
/// Selective Xaero control signal locking cave-map mode only.
pub const XAERO_NO_CAVE_MAP_SIGNAL: &str = "§n§o§c§a§v§e§m§a§p§x§a§e§r§o";
/// Selective Xaero control signal locking entity radar only.
pub const XAERO_NO_ENTITY_RADAR_SIGNAL: &str = "§n§o§e§n§t§i§t§y§r§a§d§a§r§x§a§e§r§o";

/// `minimap_mode`: how much minimap/world-map mods may do in a world this
/// client hosts — 1:1 with the server's `minimap-mode` key (OPS-4).
///
/// Default-permissive by contract: an absent TOML key reads as
/// [`HostMinimapMode::Unrestricted`], so no map feature is ever locked
/// unless the host opts in. [`HostMinimapMode::parse`] fails closed —
/// an unrecognized token is `None`, never a guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMinimapMode {
    /// Map mods run with every feature enabled (the default).
    Unrestricted,
    /// Maps run, gated by the host's `allow_*` restriction switches.
    FairPlay,
    /// No minimap/world-map features at all.
    Disabled,
}

/// `player_radar_scope`: who may appear on a player's map radar — 1:1 with
/// the server's `player-radar-scope` key (OPS-4). Like
/// [`HostMinimapMode`], absent reads as the permissive default
/// [`HostPlayerRadarScope::All`] and [`HostPlayerRadarScope::parse`] fails
/// closed on an unrecognized token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPlayerRadarScope {
    /// Every player is visible on every radar (the default).
    All,
    /// Self, operators, and party members / allies only.
    PartyOnly,
    /// Self and operators only — nobody else appears on the radar.
    None,
}

named_option!(HostMinimapMode, HostMinimapMode::Unrestricted,
    Unrestricted => "unrestricted", FairPlay => "fair_play", Disabled => "disabled");
named_option!(HostPlayerRadarScope, HostPlayerRadarScope::All,
    All => "all", PartyOnly => "party_only", None => "none");

/// `crash_report_mode`: consent gate for transmitting crash reports to the
/// optional report relay — 1:1 with
/// [`crate::crash_reporter::CrashSubmitPolicy`].
///
/// Default-safe: an absent TOML key reads as [`CrashReportMode::Ask`], so
/// crash files are written locally and nothing is transmitted until the
/// user confirms. [`CrashReportMode::parse`] fails closed — an
/// unrecognized token is `None`, never a guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashReportMode {
    /// Never send automatically; explicit user confirmation required.
    Ask,
    /// Automatic send for crash reports only; manual bug reports still
    /// require confirmation.
    AutoCrashOnly,
    /// Local files only — no report ever leaves the machine.
    Off,
}

named_option!(CrashReportMode, CrashReportMode::Ask,
    Ask => "ask", AutoCrashOnly => "auto_crash_only", Off => "off");

impl CrashReportMode {
    /// The [`CrashSubmitPolicy`] consent gate this mode maps onto.
    pub const fn submit_policy(self) -> CrashSubmitPolicy {
        match self {
            Self::Ask => CrashSubmitPolicy::Ask,
            Self::AutoCrashOnly => CrashSubmitPolicy::AutoCrashOnly,
            Self::Off => CrashSubmitPolicy::Off,
        }
    }
}

/// Map-mod fair-play policy for a world this client hosts directly
/// (integrated server, LAN share, or a `MEGU-XXXX-XXXX` friend relay).
///
/// The canonical state is the five-switch granular policy shared with the
/// server (OPS-4): `minimap_mode`, `allow_cave_map`, `allow_mob_radar`,
/// `player_radar_scope` and `allow_waypoint_teleport`. The pre-granular
/// spellings survive for backward compatibility: `minimap_fair_play`
/// mirrors `minimap_mode != Unrestricted` (TOML `minimap_fair_play` maps
/// onto the mode), and `allow_entity_radar` mirrors `allow_mob_radar` —
/// every parser and resolver keeps each mirrored pair in sync.
///
/// Xaero's Minimap/WorldMap honor server-sent `§`-coded control strings that
/// lock cave-map mode and entity radar; the waypoint-teleport and
/// player-radar flags carry the same idea and are forwarded to the hosted
/// server as env vars alongside the control signal (see `integrated.rs`).
/// All seven keys are optional in TOML and keep their permissive defaults
/// when a settings file written before this feature omits them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostMapFairPlaySettings {
    /// Legacy master switch: `true` whenever the hosted world restricts
    /// map mods, i.e. `minimap_mode != HostMinimapMode::Unrestricted` —
    /// the parsers and resolvers keep the two in sync. When `false`,
    /// hosted clients get [`XAERO_RESET_SIGNAL`] regardless of the
    /// `allow_*` flags.
    pub minimap_fair_play: bool,
    /// Cave-map mode (below-ground ore/cave exposure) stays allowed.
    pub allow_cave_map: bool,
    /// Entity radar stays allowed — the pre-granular spelling of
    /// `allow_mob_radar`; the two fields always carry the same value.
    pub allow_entity_radar: bool,
    /// World-map waypoint teleportation stays allowed.
    pub allow_waypoint_teleport: bool,
    /// Granular minimap mode: `unrestricted` (default), `fair_play`
    /// (maps run gated by the `allow_*` switches) or `disabled` (no map
    /// features at all).
    pub minimap_mode: HostMinimapMode,
    /// Mob/entity radar stays allowed — the server-parity spelling of
    /// `allow_entity_radar`.
    pub allow_mob_radar: bool,
    /// Who may appear on hosted players' map radar: `all` (default),
    /// `party_only`, or `none`.
    pub player_radar_scope: HostPlayerRadarScope,
}

impl Default for HostMapFairPlaySettings {
    fn default() -> Self {
        Self {
            minimap_fair_play: false,
            allow_cave_map: true,
            allow_entity_radar: true,
            allow_waypoint_teleport: true,
            minimap_mode: HostMinimapMode::Unrestricted,
            allow_mob_radar: true,
            player_radar_scope: HostPlayerRadarScope::All,
        }
    }
}

impl HostMapFairPlaySettings {
    /// The `§`-coded control signal a hosted server broadcasts to joining
    /// clients. Deterministic: [`XAERO_RESET_SIGNAL`] when no restriction
    /// applies (fair play off and `minimap_mode` `Unrestricted`),
    /// [`XAERO_FAIR_PLAY_SIGNAL`] under `Disabled` mode — the strongest
    /// Xaero lock, since the protocol has no dedicated disable code — or
    /// when cave maps and entity radar are both locked, otherwise the
    /// reset signal followed by the selective lock code for each feature
    /// that stays blocked. `allow_waypoint_teleport` and
    /// `player_radar_scope` are not Xaero `§`-code features — they ride
    /// env vars to the hosted server instead.
    pub fn xaero_control_string(&self) -> String {
        let restricted =
            self.minimap_fair_play || self.minimap_mode != HostMinimapMode::Unrestricted;
        if !restricted {
            return XAERO_RESET_SIGNAL.to_string();
        }
        let cave_locked = !self.allow_cave_map;
        let radar_locked = !self.allow_entity_radar || !self.allow_mob_radar;
        if self.minimap_mode == HostMinimapMode::Disabled || (cave_locked && radar_locked) {
            return XAERO_FAIR_PLAY_SIGNAL.to_string();
        }
        let mut signal = String::from(XAERO_RESET_SIGNAL);
        if cave_locked {
            signal.push_str(XAERO_NO_CAVE_MAP_SIGNAL);
        }
        if radar_locked {
            signal.push_str(XAERO_NO_ENTITY_RADAR_SIGNAL);
        }
        signal
    }
}

/// Quality-of-life toggles that do not change rendering: audio limiting,
/// smooth zoom, tool-durability warnings, and chat history. Persisted under
/// the `[qol]` TOML table; every key is optional and falls back to the
/// permissive default when absent, so settings files written before this
/// section existed keep working unchanged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClientQolSettings {
    /// Hard ceiling for the mixed audio buffer, `0.0..=1.0`. The default
    /// `1.0` leaves the mix untouched, matching vanilla's unity gain;
    /// dialing it below `1.0` opts into limiting stacked loud sounds.
    pub max_volume_cap: f32,
    /// How many instances of the same `(sound_id, cell)` may play per tick
    /// before redundant stacking is attenuated/suppressed, `1..=32`.
    pub max_concurrent_same_sound: u8,
    /// Fully-zoomed FOV divisor while the zoom key is held, `1.5..=10.0`.
    pub zoom_divisor: f32,
    /// Warn when a tool's remaining durability drops to this percent of
    /// max, `0..=100`. Defaults to `0` (off): vanilla 1.21.1 has no
    /// low-durability overlay, so the shipped client must not paint one.
    pub tool_warn_percent: u8,
    /// When `true`, the final swing that would break a tool is blocked.
    /// Defaults to `false` so vanilla breaking behavior is unchanged unless
    /// the player opts in.
    pub prevent_tool_break: bool,
    /// Chat history ring capacity in lines, `100..=5000`.
    pub chat_history_lines: usize,
    /// Whether chat history survives a server disconnect/reconnect.
    pub retain_chat_on_reconnect: bool,
}

impl Default for ClientQolSettings {
    fn default() -> Self {
        Self {
            max_volume_cap: DEFAULT_MAX_VOLUME_CAP,
            max_concurrent_same_sound: DEFAULT_MAX_CONCURRENT_SAME_SOUND,
            zoom_divisor: DEFAULT_ZOOM_DIVISOR,
            // Pure vanilla out of the box: vanilla has no low-durability
            // warning overlay, so the threshold ships disabled and a player
            // opts in with any non-zero percent.
            tool_warn_percent: 0,
            prevent_tool_break: false,
            // Vanilla ships a 100-line chat ring and drops it on
            // reconnect; larger values stay available via config.
            chat_history_lines: MIN_CHAT_HISTORY_LINES,
            retain_chat_on_reconnect: false,
        }
    }
}

/// The "seamless" tiny-annoyance QoL toggles: nine opinionated helpers
/// that are all strictly opt-in (`false` by default), so a player who
/// never opens the settings file sees vanilla 1.21.1 behavior exactly.
/// Persisted under the `[qol]` TOML table next to [`ClientQolSettings`];
/// a separate struct so integrations constructing `ClientQolSettings`
/// literals keep compiling unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClientSeamlessQolSettings {
    /// Opt-in auto-reconnect after an unexpected disconnect (with a
    /// capped exponential backoff; server refusals are never redialed).
    /// `false` by default — a strict opt-in.
    pub auto_reconnect: bool,
    /// Opt-in automatic hotbar-stack replenish from the inventory.
    /// `false` by default.
    pub auto_replenish: bool,
    /// Opt-in quick-stack-to-nearby-chests helper. `false` by default.
    pub quick_stack_nearby: bool,
    /// Opt-in hunger/saturation preview on food tooltips and the hunger
    /// bar. `false` by default (yields to a dedicated food-stats mod).
    pub food_saturation_preview: bool,
    /// Show a compact contents summary on Shulker Box / Bundle tooltips.
    /// `false` by default: the tooltip is vanilla's, and the row yields to
    /// a dedicated shulker-tooltip mod when one is installed.
    pub shulker_tooltip_peek: bool,
    /// Keep the chat view anchored while reading scrollback instead of
    /// yanking to the newest line. `false` by default — vanilla always
    /// pins the newest line, so the lock is an explicit opt-in.
    pub chat_scroll_lock: bool,
    /// Show the top-right toast stack (connection status, warnings).
    /// `false` by default: vanilla 1.21.1 has no toast surface outside its
    /// own advancement/recipe toasts.
    pub toast_notifications: bool,
    /// JEI/EMI-style recipe side-overlay beside open containers
    /// (`Ctrl+O` toggles it in-game). `false` by default — opt-in.
    pub recipe_overlay_enabled: bool,
    /// Immersive-Portals-style see-through dimension gates (built-in module
    /// #6 in the Mods screen). `false` by default: vanilla 1.21.1 hard-cuts
    /// at a portal, and the see-through gate passes only run while a player
    /// explicitly asks for them, so a client that never opens this file
    /// keeps 1.21.1's own transition exactly.
    pub seamless_portals: bool,
}

/// Everything a player can tune. Fields are self-documenting; the TOML file
/// mirrors them 1:1.
/// Persisted built-in visual style preset (`vanilla` by default).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClientVisualPreset {
    #[default]
    Vanilla,
    MeguNatural,
}

impl ClientVisualPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vanilla => "vanilla",
            Self::MeguNatural => "megu_natural",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "vanilla" => Some(Self::Vanilla),
            "megu_natural" | "megu-natural" | "natural" => Some(Self::MeguNatural),
            _ => None,
        }
    }
}

/// Persisted sub-toggles under `world_effects`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientWorldEffectsDetail {
    pub water_splash: bool,
    pub ripples: bool,
    pub cherry_leaves: bool,
    pub autumn_leaves: bool,
    pub cold_breath: bool,
    pub night_sky: bool,
}

impl Default for ClientWorldEffectsDetail {
    fn default() -> Self {
        Self {
            water_splash: true,
            ripples: true,
            cherry_leaves: true,
            autumn_leaves: true,
            cold_breath: true,
            night_sky: true,
        }
    }
}

/// Persisted Megu visual-style preset and opt-in experience toggles.
/// Every opt-in toggle defaults to `false` (`Vanilla` preset) so fresh
/// installations stay on the zero-cost Pure Vanilla render path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientVisualSettings {
    pub preset: ClientVisualPreset,
    pub blocks_and_skins_3d: bool,
    pub world_effects: bool,
    pub world_effects_detail: ClientWorldEffectsDetail,
    pub spatial_audio_3d: bool,
    pub camera_micro_motion: bool,
    pub cubic_3d_flora: bool,
    pub cubic_3d_blocks: bool,
    pub hybrid_cubic_clouds: bool,
    pub stellar_night_sky: bool,
}

/// Normalized skin-model selector (`"auto"` / `"wide"` / `"slim"`).
pub fn normalize_skin_model(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some("auto"),
        "wide" | "classic" | "steve" => Some("wide"),
        "slim" | "alex" => Some("slim"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClientSettings {
    pub preset: QualityPreset,
    /// `6..=32` chunks; also the LOD `full_detail_radius` boundary.
    pub view_distance: u8,
    pub distant_horizon: DistantHorizon,
    pub clouds: CloudMode,
    pub particles: ParticleLevel,
    pub smooth_lighting: bool,
    pub entity_shadows: bool,
    /// Eye-comfort exposure limiter: prevents harsh whiteout/glare on
    /// snow, sand, and stacked torches while keeping warm Minecraft
    /// colors. Default `false` — vanilla has no such shoulder, so absent
    /// configuration must not invent one.
    pub comfort_exposure: bool,
    /// Dynamic colored lights contributed by Vanilla + Redstone + modded
    /// blocks, items, and mobs. Default `false` — vanilla 1.21.1 lights
    /// the world with the baked lightmap alone, so colored block lights
    /// stay an explicit opt-in.
    pub dynamic_lights: bool,
    /// 3D & 2D enchanted item/armor shimmer. Default `true`.
    pub enchantment_glint: bool,
    /// Soft indirect bounce & hemisphere reflection so shadowed or
    /// back-facing surfaces never drop to pitch black. Default `false` —
    /// vanilla's shadowed surfaces come from the lightmap alone.
    pub indirect_light_bounce: bool,
    /// Opt-in realistic shadow-light gameplay for worlds this client
    /// hosts or plays locally (mob spawning, undead daylight burn, crop
    /// growth, dynamic-light spawn suppression). Remote servers keep
    /// their own host settings. Default `false`.
    pub directional_shadow_gameplay: bool,
    /// Opt-in O(1) unloaded-chunk catch-up for worlds this client hosts
    /// or plays locally (furnaces, crops, headless factories tick while
    /// their chunk stays unloaded). Remote servers keep their own host
    /// settings. Default `false`.
    pub lazy_catchup_gameplay: bool,
    /// Opt-in lazy cave meshing (Megu Settings → Video): sections the
    /// renderer's portal BFS cannot reach from the camera stay queued in
    /// `MeshCache::dirty` instead of burning mesh-build time, plus a
    /// one-ring prefetch. Vanilla draws only reachable sections anyway,
    /// so the drawn set is unchanged; default `false` pending central
    /// RX 7800 XT measurement.
    pub lazy_cave_meshing: bool,
    /// `30..=110` degrees.
    pub fov: u8,
    /// Mouse-look sensitivity percent `10..=200` (`100` = 1.0×).
    pub mouse_sensitivity_pct: u16,
    /// Vanilla `SoundSource` (`avq`) volume sliders, percent `0..=100`,
    /// one per bus. `volume_master` scales every source; the other nine
    /// scale only their own category (`volume_friendly` is
    /// `soundCategory.neutral`, keeping its historical key).
    pub volume_master: u8,
    pub volume_music: u8,
    /// `soundCategory.record` (jukebox/note blocks).
    pub volume_record: u8,
    /// `soundCategory.weather`.
    pub volume_weather: u8,
    pub volume_blocks: u8,
    pub volume_hostile: u8,
    pub volume_friendly: u8,
    /// `soundCategory.player`.
    pub volume_players: u8,
    /// `soundCategory.ambient`.
    pub volume_ambient: u8,
    /// `soundCategory.voice`.
    pub volume_voice: u8,
    /// Vanilla `Options.directionalAudio`, default `false`.
    pub directional_audio: bool,
    /// Opt-in proximity voice chat (`VCR1`), default `false`: vanilla 1.21.1
    /// has no voice chat at all, so no microphone is opened and no UDP socket
    /// is bound until the player turns this on. With it off the client is
    /// byte-for-byte vanilla on the audio path.
    pub proximity_voice_enabled: bool,
    /// Transmit mode while proximity voice is on, default `true`
    /// (push-to-talk). A session must never open a hot microphone just because
    /// voice was enabled, so the mode that requires an explicit key press is
    /// the default.
    pub voice_push_to_talk: bool,
    /// Silence the microphone while staying connected and hearing others.
    pub voice_mic_muted: bool,
    /// Whisper mode: the relay shrinks the audible radius and the mix drops the
    /// level, so a whisper reads as a whisper inside that radius.
    pub voice_whisper: bool,
    /// `host:port` of the `VCR1` relay to join. Empty — the default — means
    /// "use the `megu:voice_v1` notice the server sends over the game
    /// connection", which is the only endpoint a vanilla server can advertise.
    pub voice_relay_addr: String,
    pub vsync: bool,
    /// `None` = unlimited; `Some(10..=2000)` otherwise.
    pub max_fps: Option<u32>,
    /// Frame-rate cap applied while the window is unfocused, in the spirit
    /// of Vanilla's "Dynamic FPS" graphics toggle: `0` disables background
    /// throttling entirely, `1..=240` caps background frames. Defaults to
    /// [`DEFAULT_BACKGROUND_FPS_LIMIT`].
    pub background_fps_limit: u16,
    /// Free host-RAM cache budget in MiB (`ram_budget_mib`): `0` = Auto
    /// lets the runtime pick a sane share of the detected host RAM;
    /// `> 0` caps how much RAM the chunk/asset caches may hold. The live
    /// OOM guard trims distant caches early whenever host available RAM
    /// drops low, so a high cap can never get the process OOM-killed —
    /// the budget never pre-allocates anything.
    pub ram_budget_mib: u32,
    /// GPU pipeline selection: `auto` negotiates from hardware
    /// capabilities, `classic-low-spec` pins the minimal-hardware path for
    /// legacy Intel integrated GPUs (pure wgpu Vulkan 1.1 / DX12 / Metal core).
    pub gpu_backend: RenderBackendPreference,
    /// Selected shaderpack: an external OptiFine/Iris/DistantHorizons pack
    /// (zip or directory) or a Megu native WGSL pack (`megu-shader.toml`).
    /// `None` — the default on every preset — keeps built-in rendering;
    /// packs that exceed the GPU's capabilities fail closed back to it.
    pub shader_pack: Option<String>,
    /// Whether the selected shader pack is active.
    pub shaders_enabled: bool,
    pub builtin_looking_at_hud: bool,
    pub inventory_drag_controls: bool,
    pub builtin_inventory_sort: bool,
    pub zsh_command_bar: bool,
    pub show_support_links: bool,
    pub show_subtitles: bool,
    pub plamo_auto_translation_pack: bool,
    pub compact_debug_hud_enabled: bool,
    pub compact_debug_hud_segments: u16,
    /// Optional `profile.<NAME>` inside the pack's `shaders.properties`
    /// activated on load; `None` uses the pack's own defaults.
    pub shader_profile: Option<String>,
    /// Map-mod fair-play policy applied when this client hosts a world
    /// (integrated server, LAN share, friend relay); ignored on plain
    /// client joins to a remote server.
    pub map_fair_play: HostMapFairPlaySettings,
    /// Quality-of-life toggles (audio limiter, zoom, tool warnings, chat
    /// history) persisted under the `[qol]` TOML table.
    pub qol: ClientQolSettings,
    /// Seamless tiny-annoyance QoL helpers (auto-reconnect, replenish,
    /// quick stack, food preview, shulker peek, chat scroll-lock,
    /// toasts) plus the see-through Seamless Portals gate, persisted in
    /// the same `[qol]` table.
    pub seamless_qol: ClientSeamlessQolSettings,
    /// Crash-report consent policy (`crash_report_mode`): `ask` (the
    /// default) writes reports locally and asks before transmitting,
    /// `auto_crash_only` relays crash fingerprints without prompting, and
    /// `off` disables submission entirely.
    pub crash_report_mode: CrashReportMode,
    /// Optional report relay endpoint (`report_endpoint`):
    /// `https://<host>` or loopback `http://127.0.0.1:<port>/...` — the
    /// same allowlist [`crate::crash_reporter::parse_report_url`]
    /// enforces. `None` — the default — means zero network egress:
    /// reports stay on disk under `crash-reports/` no matter the mode.
    pub report_endpoint: Option<String>,
    pub fullscreen: bool,
    pub mouse_invert_y: bool,
    pub gamma_pct: u16,
    /// `0` = automatic, `1..=4` are fixed UI scale factors.
    pub gui_scale: u8,
    pub keys: KeyBindings,
    /// Bindings for every action outside the legacy [`KeyBindings`] struct —
    /// the rest of the vanilla 1.21.1 action set plus arbitrary mod
    /// `KeyMapping`s. Keyed by the canonical `key.*` translation key
    /// (`key.hotbar.3`, `key.zzzmod.toggle_jetpack`); a value is a canonical
    /// input name, and [`UNBOUND_INPUT`] means the action fires on nothing.
    /// Actions with a legacy [`KeyBindings`] slot are stored there instead,
    /// so each binding has exactly one owner.
    pub extra_keybinds: BTreeMap<String, String>,
    /// Persisted Megu visual-style preset and experience toggles (`[visual]`).
    pub visual: ClientVisualSettings,
    /// Persisted UI locale code (e.g. `"en_us"`, `"ja_jp"`).
    pub locale: String,
    /// Smooth camera zoom easing (`false` = instant vanilla Optifine-style snap).
    pub smooth_zoom: bool,
    /// Optional local custom skin PNG path (`None` = Mojang/default skin).
    pub custom_skin_path: Option<String>,
    /// Player arm model override (`"auto"`, `"wide"`, or `"slim"`).
    pub skin_model: String,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self::from_preset(QualityPreset::Balanced)
    }
}

// `ClientQolSettings` carries f32 fields, so `Eq` cannot be derived. Every
// float is clamped to a finite range on every construction/parse path, so
// reflexivity holds in practice; `Eq` is still required by `CliConfig`'s
// derive in `cli.rs`.
impl Eq for ClientSettings {}

/// One parsed `megu-client.toml` document: the resolved settings, the
/// warnings, and which keys the document actually defined — static setting
/// keys plus the dynamic `[keybinds]` ids.
struct ParsedSettingsToml {
    settings: ClientSettings,
    warnings: Vec<String>,
    seen: Vec<&'static str>,
    seen_keybinds: Vec<String>,
}

macro_rules! define_setting_key_handlers {
    (
        enum_keys { $(($enum_key:literal, $($enum_field:tt).+, $enum_ty:ty),)+ }
        bool_keys { $(($bool_key:literal, $($bool_field:tt).+),)+ }
        bool_aliases { $(($bool_alias_key:literal, $bool_alias:literal, $($bool_alias_field:tt).+),)+ }
        int_keys { $(($int_key:literal, $($int_field:tt).+, $int_ty:ty, $int_min:expr, $int_max:expr),)+ }
        int_aliases { $(($int_alias_key:literal, $int_alias:literal, $($int_alias_field:tt).+, $int_alias_ty:ty, $int_alias_min:expr, $int_alias_max:expr),)+ }
        float_keys { $(($float_key:literal, $($float_field:tt).+, $float_min:expr, $float_max:expr),)+ }
    ) => {
        fn parse_declared_setting_key(
            settings: &mut ClientSettings,
            key: &str,
            value: &str,
            warnings: &mut Vec<String>,
            seen: &mut Vec<&'static str>,
        ) -> bool {
            $(
                if key == $enum_key {
                    match <$enum_ty>::parse(value) {
                        Some(parsed) => {
                            settings.$($enum_field).+ = parsed;
                            seen.push($enum_key);
                        }
                        None => invalid_toml_value(key, value, warnings),
                    }
                    return true;
                }
            )+
            $(
                if key == $bool_key {
                    match parse_bool(value) {
                        Some(parsed) => {
                            settings.$($bool_field).+ = parsed;
                            seen.push($bool_key);
                        }
                        None => invalid_toml_value(key, value, warnings),
                    }
                    return true;
                }
            )+
            $(
                if key == $bool_alias_key || key == $bool_alias {
                    match parse_bool(value) {
                        Some(parsed) => {
                            settings.$($bool_alias_field).+ = parsed;
                            seen.push($bool_alias_key);
                        }
                        None => invalid_toml_value(key, value, warnings),
                    }
                    return true;
                }
            )+
            $(
                if key == $int_key {
                    match value.parse::<i64>() {
                        Ok(parsed) => {
                            settings.$($int_field).+ =
                                clamp_i64(parsed, $int_min, $int_max, key, warnings) as $int_ty;
                            seen.push($int_key);
                        }
                        Err(_) => invalid_toml_value(key, value, warnings),
                    }
                    return true;
                }
            )+
            $(
                if key == $int_alias_key || key == $int_alias {
                    match value.parse::<i64>() {
                        Ok(parsed) => {
                            settings.$($int_alias_field).+ = clamp_i64(
                                parsed,
                                $int_alias_min,
                                $int_alias_max,
                                key,
                                warnings,
                            ) as $int_alias_ty;
                            seen.push($int_alias_key);
                        }
                        Err(_) => invalid_toml_value(key, value, warnings),
                    }
                    return true;
                }
            )+
            $(
                if key == $float_key {
                    match value.parse::<f32>() {
                        Ok(parsed) if parsed.is_finite() => {
                            settings.$($float_field).+ =
                                clamp_f32(parsed, $float_min, $float_max, key, warnings);
                            seen.push($float_key);
                        }
                        _ => invalid_toml_value(key, value, warnings),
                    }
                    return true;
                }
            )+
            false
        }

        fn apply_declared_setting_key(
            target: &mut ClientSettings,
            parsed: &ClientSettings,
            key: &str,
        ) -> bool {
            $(
                if key == $enum_key {
                    target.$($enum_field).+ = parsed.$($enum_field).+;
                    return true;
                }
            )+
            $(
                if key == $bool_key {
                    target.$($bool_field).+ = parsed.$($bool_field).+;
                    return true;
                }
            )+
            $(
                if key == $bool_alias_key {
                    target.$($bool_alias_field).+ = parsed.$($bool_alias_field).+;
                    return true;
                }
            )+
            $(
                if key == $int_key {
                    target.$($int_field).+ = parsed.$($int_field).+;
                    return true;
                }
            )+
            $(
                if key == $int_alias_key {
                    target.$($int_alias_field).+ = parsed.$($int_alias_field).+;
                    return true;
                }
            )+
            $(
                if key == $float_key {
                    target.$($float_field).+ = parsed.$($float_field).+;
                    return true;
                }
            )+
            false
        }
    };
}

define_setting_key_handlers! {
    enum_keys {
        ("preset", preset, QualityPreset),
        ("distant_horizon", distant_horizon, DistantHorizon),
        ("clouds", clouds, CloudMode),
        ("particles", particles, ParticleLevel),
        ("gpu_backend", gpu_backend, RenderBackendPreference),
        ("crash_report_mode", crash_report_mode, CrashReportMode),
        ("player_radar_scope", map_fair_play.player_radar_scope, HostPlayerRadarScope),
        ("visual_preset", visual.preset, ClientVisualPreset),
    }
    bool_keys {
        ("smooth_lighting", smooth_lighting),
        ("entity_shadows", entity_shadows),
        ("comfort_exposure", comfort_exposure),
        ("dynamic_lights", dynamic_lights),
        ("enchantment_glint", enchantment_glint),
        ("indirect_light_bounce", indirect_light_bounce),
        ("directional_shadow_gameplay", directional_shadow_gameplay),
        ("lazy_catchup_gameplay", lazy_catchup_gameplay),
        ("lazy_cave_meshing", lazy_cave_meshing),
        ("vsync", vsync),
        ("fullscreen", fullscreen),
        ("mouse_invert_y", mouse_invert_y),
        ("directional_audio", directional_audio),
        ("proximity_voice_enabled", proximity_voice_enabled),
        ("voice_push_to_talk", voice_push_to_talk),
        ("voice_mic_muted", voice_mic_muted),
        ("voice_whisper", voice_whisper),
        ("shaders_enabled", shaders_enabled),
        ("builtin_looking_at_hud", builtin_looking_at_hud),
        ("builtin_inventory_sort", builtin_inventory_sort),
        ("zsh_command_bar", zsh_command_bar),
        ("show_support_links", show_support_links),
        ("show_subtitles", show_subtitles),
        ("plamo_auto_translation_pack", plamo_auto_translation_pack),
        ("allow_cave_map", map_fair_play.allow_cave_map),
        ("allow_waypoint_teleport", map_fair_play.allow_waypoint_teleport),
        ("prevent_tool_break", qol.prevent_tool_break),
        ("retain_chat_on_reconnect", qol.retain_chat_on_reconnect),
        ("smooth_zoom", smooth_zoom),
        ("auto_reconnect", seamless_qol.auto_reconnect),
        ("auto_replenish", seamless_qol.auto_replenish),
        ("quick_stack_nearby", seamless_qol.quick_stack_nearby),
        ("food_saturation_preview", seamless_qol.food_saturation_preview),
        ("shulker_tooltip_peek", seamless_qol.shulker_tooltip_peek),
        ("chat_scroll_lock", seamless_qol.chat_scroll_lock),
        ("toast_notifications", seamless_qol.toast_notifications),
        ("recipe_overlay_enabled", seamless_qol.recipe_overlay_enabled),
        ("seamless_portals", seamless_qol.seamless_portals),
        ("blocks_and_skins_3d", visual.blocks_and_skins_3d),
        ("world_effects", visual.world_effects),
        ("world_effects_water_splash", visual.world_effects_detail.water_splash),
        ("world_effects_ripples", visual.world_effects_detail.ripples),
        ("world_effects_cherry_leaves", visual.world_effects_detail.cherry_leaves),
        ("world_effects_autumn_leaves", visual.world_effects_detail.autumn_leaves),
        ("world_effects_cold_breath", visual.world_effects_detail.cold_breath),
        ("world_effects_night_sky", visual.world_effects_detail.night_sky),
        ("spatial_audio_3d", visual.spatial_audio_3d),
        ("camera_micro_motion", visual.camera_micro_motion),
        ("cubic_3d_flora", visual.cubic_3d_flora),
        ("cubic_3d_blocks", visual.cubic_3d_blocks),
        ("hybrid_cubic_clouds", visual.hybrid_cubic_clouds),
        ("stellar_night_sky", visual.stellar_night_sky),
    }
    bool_aliases {
        ("inventory_drag_controls", "builtin_mouse_tweaks", inventory_drag_controls),
        ("compact_debug_hud_enabled", "mini_hud_enabled", compact_debug_hud_enabled),
    }
    int_keys {
        ("view_distance", view_distance, u8, i64::from(MIN_VIEW_DISTANCE), i64::from(MAX_VIEW_DISTANCE)),
        ("fov", fov, u8, i64::from(MIN_FOV), i64::from(MAX_FOV)),
        ("mouse_sensitivity_pct", mouse_sensitivity_pct, u16, 10, 200),
        ("volume_master", volume_master, u8, 0, 100),
        ("volume_music", volume_music, u8, 0, 100),
        ("volume_record", volume_record, u8, 0, 100),
        ("volume_weather", volume_weather, u8, 0, 100),
        ("volume_blocks", volume_blocks, u8, 0, 100),
        ("volume_hostile", volume_hostile, u8, 0, 100),
        ("volume_friendly", volume_friendly, u8, 0, 100),
        ("volume_players", volume_players, u8, 0, 100),
        ("volume_ambient", volume_ambient, u8, 0, 100),
        ("volume_voice", volume_voice, u8, 0, 100),
        ("background_fps_limit", background_fps_limit, u16, 0, i64::from(MAX_BACKGROUND_FPS)),
        ("ram_budget_mib", ram_budget_mib, u32, 0, i64::from(u32::MAX)),
        ("gamma_pct", gamma_pct, u16, 50, 200),
        ("gui_scale", gui_scale, u8, 0, 4),
        ("max_concurrent_same_sound", qol.max_concurrent_same_sound, u8, i64::from(MIN_MAX_CONCURRENT_SAME_SOUND), i64::from(MAX_MAX_CONCURRENT_SAME_SOUND)),
        ("tool_warn_percent", qol.tool_warn_percent, u8, 0, i64::from(MAX_TOOL_WARN_PERCENT)),
        ("chat_history_lines", qol.chat_history_lines, usize, MIN_CHAT_HISTORY_LINES as i64, MAX_CHAT_HISTORY_LINES as i64),
    }
    int_aliases {
        ("compact_debug_hud_segments", "mini_hud_segments", compact_debug_hud_segments, u16, 0, 511),
    }
    float_keys {
        ("max_volume_cap", qol.max_volume_cap, 0.0, MAX_VOLUME_CAP),
        ("zoom_divisor", qol.zoom_divisor, MIN_ZOOM_DIVISOR, MAX_ZOOM_DIVISOR),
    }
}

impl ClientSettings {
    /// One named bundle. `Custom` seeds the same defaults as `Balanced`;
    /// the preset merely records that the player then tuned fields.
    pub fn from_preset(preset: QualityPreset) -> Self {
        let mut settings = Self {
            preset,
            view_distance: DEFAULT_VIEW_DISTANCE,
            distant_horizon: DistantHorizon::Off,
            clouds: CloudMode::Fancy,
            particles: ParticleLevel::All,
            smooth_lighting: true,
            entity_shadows: true,
            comfort_exposure: false,
            dynamic_lights: false,
            enchantment_glint: true,
            indirect_light_bounce: false,
            directional_shadow_gameplay: false,
            lazy_catchup_gameplay: false,
            lazy_cave_meshing: false,
            fov: DEFAULT_FOV,
            mouse_sensitivity_pct: 100,
            volume_master: 100,
            volume_music: 100,
            volume_record: 100,
            volume_weather: 100,
            volume_blocks: 100,
            volume_hostile: 100,
            volume_friendly: 100,
            volume_players: 100,
            volume_ambient: 100,
            volume_voice: 100,
            directional_audio: false,
            // Proximity voice is entirely Megu's: off until asked for, and then
            // in the mode that needs an explicit key press.
            proximity_voice_enabled: false,
            voice_push_to_talk: true,
            voice_mic_muted: false,
            voice_whisper: false,
            voice_relay_addr: String::new(),
            vsync: true,
            max_fps: None,
            background_fps_limit: DEFAULT_BACKGROUND_FPS_LIMIT,
            ram_budget_mib: 0,
            gpu_backend: RenderBackendPreference::Auto,
            shader_pack: None,
            shaders_enabled: false,
            // Pure vanilla out of the box: the built-in Jade-style HUD is
            // opt-in like the other mod-overlapping helpers.
            builtin_looking_at_hud: false,
            inventory_drag_controls: false,
            builtin_inventory_sort: false,
            zsh_command_bar: false,
            show_support_links: false,
            show_subtitles: false,
            plamo_auto_translation_pack: false,
            compact_debug_hud_enabled: false,
            compact_debug_hud_segments: 0b1_1111,
            shader_profile: None,
            map_fair_play: HostMapFairPlaySettings::default(),
            qol: ClientQolSettings::default(),
            seamless_qol: ClientSeamlessQolSettings::default(),
            crash_report_mode: CrashReportMode::default(),
            report_endpoint: None,
            fullscreen: false,
            mouse_invert_y: false,
            gamma_pct: 100,
            gui_scale: 0,
            keys: KeyBindings::default(),
            extra_keybinds: BTreeMap::new(),
            visual: ClientVisualSettings::default(),
            locale: "en_us".to_owned(),
            smooth_zoom: false,
            custom_skin_path: None,
            skin_model: "auto".to_owned(),
        };
        match preset {
            QualityPreset::Fast => {
                settings.view_distance = 8;
                settings.clouds = CloudMode::Fast;
                settings.particles = ParticleLevel::Decreased;
                settings.smooth_lighting = false;
                settings.entity_shadows = false;
            }
            QualityPreset::High => {
                settings.view_distance = 16;
                settings.distant_horizon = DistantHorizon::Medium;
            }
            QualityPreset::Ultra => {
                settings.view_distance = MAX_VIEW_DISTANCE;
                settings.distant_horizon = DistantHorizon::Far;
            }
            QualityPreset::Balanced | QualityPreset::Custom => {}
        }
        settings
    }

    /// Derive the [`LodConfig`] for the chunk-LOD subsystem, or `None` when
    /// `distant_horizon` is `Off`. `view_distance` becomes the full-detail
    /// radius and the horizon maps straight onto the coarse-LOD radius;
    /// fine LOD fills the midpoint so the tier ordering invariant
    /// `full <= fine <= coarse` always holds.
    pub fn to_lod_config(&self) -> Option<LodConfig> {
        let coarse = match self.distant_horizon {
            DistantHorizon::Off => return None,
            DistantHorizon::Medium => DISTANT_HORIZON_MEDIUM_CHUNKS,
            DistantHorizon::Far => DISTANT_HORIZON_FAR_CHUNKS,
        };
        let full = i32::from(self.view_distance);
        Some(LodConfig {
            full_detail_radius: full,
            fine_lod_radius: (full + coarse) / 2,
            coarse_lod_radius: coarse,
            max_memory_bytes: LOD_MEMORY_BUDGET_BYTES,
            ..LodConfig::default()
        })
    }

    /// Engine optimizations active for this session. Always
    /// [`BuiltInOptimizations::ALL_ON`]: these flags are intentionally not
    /// loadable from the user config so players never face a technical
    /// toggle that only makes the game slower when flipped.
    pub fn engine_optimizations(&self) -> BuiltInOptimizations {
        let _ = self;
        BuiltInOptimizations::ALL_ON
    }

    /// Serialize to the human-readable `megu-client.toml` format.
    pub fn to_toml(&self) -> String {
        let max_fps = match self.max_fps {
            None => "\"unlimited\"".to_string(),
            Some(MAX_FPS_MATCH_MONITOR) => "\"monitor\"".to_string(),
            Some(v) => v.to_string(),
        };
        // Shader selectors are omitted entirely when unset so a default
        // file carries no shaderpack noise; [`is_valid_shader_selector`]
        // keeps programmatically-set unwritable values from producing
        // malformed TOML.
        let mut shader_lines = String::new();
        if let Some(pack) = &self.shader_pack {
            if is_valid_shader_selector(pack) {
                shader_lines.push_str(&format!("shader_pack = \"{pack}\"\n"));
            }
        }
        if let Some(profile) = &self.shader_profile {
            if is_valid_shader_selector(profile) {
                shader_lines.push_str(&format!("shader_profile = \"{profile}\"\n"));
            }
        }
        shader_lines.push_str(&format!("shaders_enabled = {}\n", self.shaders_enabled));
        shader_lines.push_str(&format!(
            "builtin_looking_at_hud = {}\n",
            self.builtin_looking_at_hud
        ));
        shader_lines.push_str(&format!(
            "inventory_drag_controls = {}\n",
            self.inventory_drag_controls
        ));
        shader_lines.push_str(&format!(
            "builtin_inventory_sort = {}\n",
            self.builtin_inventory_sort
        ));
        shader_lines.push_str(&format!("zsh_command_bar = {}\n", self.zsh_command_bar));
        shader_lines.push_str(&format!(
            "show_support_links = {}\n",
            self.show_support_links
        ));
        shader_lines.push_str(&format!("show_subtitles = {}\n", self.show_subtitles));
        shader_lines.push_str(&format!(
            "plamo_auto_translation_pack = {}\n",
            self.plamo_auto_translation_pack
        ));
        shader_lines.push_str(&format!(
            "compact_debug_hud_enabled = {}\n",
            self.compact_debug_hud_enabled
        ));
        shader_lines.push_str(&format!(
            "compact_debug_hud_segments = {}\n",
            self.compact_debug_hud_segments
        ));
        // The report endpoint is omitted entirely when unset so a default
        // file configures no egress; only values that still pass the
        // transport URL allowlist are ever written back out.
        let mut report_line = String::new();
        if let Some(endpoint) = &self.report_endpoint {
            if parse_report_url(endpoint).is_ok() {
                report_line.push_str(&format!("report_endpoint = \"{endpoint}\"\n"));
            }
        }
        // Proximity voice: the four opt-in switches are always written so the
        // off defaults are visible, while the relay address is omitted entirely
        // while empty (the default file then configures no voice endpoint at
        // all) and only ever written when the line cannot be corrupted.
        let mut voice_lines = format!(
            "proximity_voice_enabled = {}\n\
             voice_push_to_talk = {}\n\
             voice_mic_muted = {}\n\
             voice_whisper = {}\n",
            self.proximity_voice_enabled,
            self.voice_push_to_talk,
            self.voice_mic_muted,
            self.voice_whisper,
        );
        if is_valid_voice_relay_addr(&self.voice_relay_addr) {
            voice_lines.push_str(&format!(
                "voice_relay_addr = \"{}\"\n",
                self.voice_relay_addr
            ));
        }
        format!(
            "# megu client settings\n\
             preset = \"{}\"\n\
             view_distance = {}\n\
             distant_horizon = \"{}\"\n\
             clouds = \"{}\"\n\
             particles = \"{}\"\n\
             smooth_lighting = {}\n\
             entity_shadows = {}\n\
             comfort_exposure = {}\n\
             dynamic_lights = {}\n\
             enchantment_glint = {}\n\
             indirect_light_bounce = {}\n\
             directional_shadow_gameplay = {}\n\
             lazy_catchup_gameplay = {}\n\
             lazy_cave_meshing = {}\n\
             fov = {}\n\
             mouse_sensitivity_pct = {}\n\
             volume_master = {}\n\
             volume_music = {}\n\
             volume_record = {}\n\
             volume_weather = {}\n\
             volume_blocks = {}\n\
             volume_hostile = {}\n\
             volume_friendly = {}\n\
             volume_players = {}\n\
             volume_ambient = {}\n\
             volume_voice = {}\n\
             vsync = {}\n\
             max_fps = {}\n\
             background_fps_limit = {}\n\
             ram_budget_mib = {}\n\
             gpu_backend = \"{}\"\n\
             fullscreen = {}\n\
             mouse_invert_y = {}\n\
             directional_audio = {}\n\
             gamma_pct = {}\n\
             gui_scale = {}\n\
             crash_report_mode = \"{}\"\n\
             {shader_lines}\
             {report_line}\
             {voice_lines}\
             \n\
             [host_map_fair_play]\n\
             minimap_fair_play = {}\n\
             allow_cave_map = {}\n\
             allow_entity_radar = {}\n\
             allow_waypoint_teleport = {}\n\
             minimap_mode = \"{}\"\n\
             allow_mob_radar = {}\n\
             player_radar_scope = \"{}\"\n\
             \n\
             [qol]\n\
             max_volume_cap = {}\n\
             max_concurrent_same_sound = {}\n\
             zoom_divisor = {}\n\
             tool_warn_percent = {}\n\
             prevent_tool_break = {}\n\
             chat_history_lines = {}\n\
             retain_chat_on_reconnect = {}\n\
             auto_reconnect = {}\n\
             auto_replenish = {}\n\
             quick_stack_nearby = {}\n\
             food_saturation_preview = {}\n\
             shulker_tooltip_peek = {}\n\
             chat_scroll_lock = {}\n\
             toast_notifications = {}\n\
             recipe_overlay_enabled = {}\n\
             seamless_portals = {}\n\
             smooth_zoom = {}\n",
            self.preset.as_str(),
            self.view_distance,
            self.distant_horizon.as_str(),
            self.clouds.as_str(),
            self.particles.as_str(),
            self.smooth_lighting,
            self.entity_shadows,
            self.comfort_exposure,
            self.dynamic_lights,
            self.enchantment_glint,
            self.indirect_light_bounce,
            self.directional_shadow_gameplay,
            self.lazy_catchup_gameplay,
            self.lazy_cave_meshing,
            self.fov,
            self.mouse_sensitivity_pct,
            self.volume_master,
            self.volume_music,
            self.volume_record,
            self.volume_weather,
            self.volume_blocks,
            self.volume_hostile,
            self.volume_friendly,
            self.volume_players,
            self.volume_ambient,
            self.volume_voice,
            self.vsync,
            max_fps,
            self.background_fps_limit,
            self.ram_budget_mib,
            self.gpu_backend.as_str(),
            self.fullscreen,
            self.mouse_invert_y,
            self.directional_audio,
            self.gamma_pct,
            self.gui_scale,
            self.crash_report_mode.as_str(),
            self.map_fair_play.minimap_fair_play,
            self.map_fair_play.allow_cave_map,
            self.map_fair_play.allow_entity_radar,
            self.map_fair_play.allow_waypoint_teleport,
            self.map_fair_play.minimap_mode.as_str(),
            self.map_fair_play.allow_mob_radar,
            self.map_fair_play.player_radar_scope.as_str(),
            self.qol.max_volume_cap,
            self.qol.max_concurrent_same_sound,
            self.qol.zoom_divisor,
            self.qol.tool_warn_percent,
            self.qol.prevent_tool_break,
            self.qol.chat_history_lines,
            self.qol.retain_chat_on_reconnect,
            self.seamless_qol.auto_reconnect,
            self.seamless_qol.auto_replenish,
            self.seamless_qol.quick_stack_nearby,
            self.seamless_qol.food_saturation_preview,
            self.seamless_qol.shulker_tooltip_peek,
            self.seamless_qol.chat_scroll_lock,
            self.seamless_qol.toast_notifications,
            self.seamless_qol.recipe_overlay_enabled,
            self.seamless_qol.seamless_portals,
            self.smooth_zoom,
        ) + &self.to_toml_visual_and_profile() + &format!(
            "\n[keys]\nforward = \"{}\"\nback = \"{}\"\nleft = \"{}\"\nright = \"{}\"\njump = \"{}\"\nsneak = \"{}\"\nsprint = \"{}\"\ninventory = \"{}\"\ndrop = \"{}\"\nswap_offhand = \"{}\"\nchat = \"{}\"\ncommand = \"{}\"\nzoom = \"{}\"\ncamera_toggle = \"{}\"\nfullscreen = \"{}\"\nadvancements = \"{}\"\nsort_inventory = \"{}\"\n",
            self.keys.forward,
            self.keys.back,
            self.keys.left,
            self.keys.right,
            self.keys.jump,
            self.keys.sneak,
            self.keys.sprint,
            self.keys.inventory,
            self.keys.drop,
            self.keys.swap_offhand,
            self.keys.chat,
            self.keys.command,
            self.keys.zoom,
            self.keys.camera_toggle,
            self.keys.fullscreen,
            self.keys.advancements,
            self.keys.sort_inventory,
        ) + &self.to_toml_keybinds()
    }

    /// The `[visual]` table plus locale and player skin preferences.
    fn to_toml_visual_and_profile(&self) -> String {
        let v = &self.visual;
        let d = &v.world_effects_detail;
        let mut out = format!(
            "\n[visual]\n\
             visual_preset = \"{}\"\n\
             blocks_and_skins_3d = {}\n\
             world_effects = {}\n\
             world_effects_water_splash = {}\n\
             world_effects_ripples = {}\n\
             world_effects_cherry_leaves = {}\n\
             world_effects_autumn_leaves = {}\n\
             world_effects_cold_breath = {}\n\
             world_effects_night_sky = {}\n\
             spatial_audio_3d = {}\n\
             camera_micro_motion = {}\n\
             cubic_3d_flora = {}\n\
             cubic_3d_blocks = {}\n\
             hybrid_cubic_clouds = {}\n\
             stellar_night_sky = {}\n\
             locale = \"{}\"\n\
             skin_model = \"{}\"\n",
            v.preset.as_str(),
            v.blocks_and_skins_3d,
            v.world_effects,
            d.water_splash,
            d.ripples,
            d.cherry_leaves,
            d.autumn_leaves,
            d.cold_breath,
            d.night_sky,
            v.spatial_audio_3d,
            v.camera_micro_motion,
            v.cubic_3d_flora,
            v.cubic_3d_blocks,
            v.hybrid_cubic_clouds,
            v.stellar_night_sky,
            self.locale,
            normalize_skin_model(&self.skin_model).unwrap_or("auto"),
        );
        if let Some(path) = &self.custom_skin_path {
            if !path.is_empty() && !path.chars().any(|c| c == '"' || c.is_control()) {
                out.push_str(&format!("custom_skin_path = \"{path}\"\n"));
            }
        }
        out
    }

    /// The `[keybinds]` table: quoted canonical `key.*` ids mapped to their
    /// canonical input name. Emitted only when an action outside the legacy
    /// `[keys]` struct is bound, so a default file stays unchanged.
    fn to_toml_keybinds(&self) -> String {
        if self.extra_keybinds.is_empty() {
            return String::new();
        }
        let mut out = String::from("\n[keybinds]\n");
        for (translation_key, binding) in &self.extra_keybinds {
            // A control character or quote would break the line format; the
            // canonical ids this map is keyed by can carry neither, but a
            // hand-built id from a mod descriptor must never corrupt the file.
            if translation_key.chars().any(|c| c == '"' || c.is_control()) {
                continue;
            }
            out.push_str(&format!(
                "\"{translation_key}\" = \"{}\"\n",
                InputBinding::parse(binding).as_str()
            ));
        }
        out
    }

    /// Parse a `megu-client.toml` document. Returns the resolved
    /// settings plus one warning string per unknown key, invalid value, or
    /// clamped out-of-range value — malformed files degrade gracefully to
    /// defaults instead of failing.
    pub fn from_toml(text: &str) -> (ClientSettings, Vec<String>) {
        let parsed = Self::parse_toml(text);
        (parsed.settings, parsed.warnings)
    }

    /// Apply only the keys a `megu-client.toml` document actually
    /// defines onto `self`, keeping every field the file does not mention.
    /// Returns the same warnings [`ClientSettings::from_toml`] would.
    pub fn apply_toml(&mut self, text: &str) -> Vec<String> {
        let parsed = Self::parse_toml(text);
        let ParsedSettingsToml {
            settings: document,
            warnings,
            seen,
            seen_keybinds,
        } = parsed;
        for key in seen {
            if self.keys.copy_field(&document.keys, key)
                || apply_declared_setting_key(self, &document, key)
            {
                continue;
            }
            match key {
                "max_fps" => self.max_fps = document.max_fps,
                "shader_pack" => self.shader_pack = document.shader_pack.clone(),
                "shader_profile" => self.shader_profile = document.shader_profile.clone(),
                "minimap_fair_play" | "minimap_mode" => {
                    // The mirrored pair is already consistent in `parsed`.
                    self.map_fair_play.minimap_fair_play =
                        document.map_fair_play.minimap_fair_play;
                    self.map_fair_play.minimap_mode = document.map_fair_play.minimap_mode;
                }
                "allow_entity_radar" | "allow_mob_radar" => {
                    self.map_fair_play.allow_entity_radar =
                        document.map_fair_play.allow_entity_radar;
                    self.map_fair_play.allow_mob_radar = document.map_fair_play.allow_mob_radar;
                }
                "report_endpoint" => self.report_endpoint = document.report_endpoint.clone(),
                "locale" => self.locale = document.locale.clone(),
                "custom_skin_path" => self.custom_skin_path = document.custom_skin_path.clone(),
                "skin_model" => self.skin_model = document.skin_model.clone(),
                "voice_relay_addr" => self.voice_relay_addr = document.voice_relay_addr.clone(),
                _ => {}
            }
        }
        // `[keybinds]` ids are dynamic, so they overlay by id rather than
        // through the static `seen` list.
        for id in seen_keybinds {
            if let Some(action) = VanillaAction::from_id(&id) {
                let binding = document.action_binding(action);
                self.set_action_binding(action, &binding);
            } else if let Some(binding) = document.extra_keybinds.get(&id).cloned() {
                self.extra_keybinds.insert(id, binding);
            }
        }
        warnings
    }

    /// Write [`ClientSettings::to_toml`] to `path`, creating parent
    /// directories as needed.
    pub fn write_toml(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        std::fs::write(path, self.to_toml())
            .map_err(|e| format!("cannot write settings file {}: {e}", path.display()))
    }

    /// Shared TOML parser: resolved settings, warnings, and the list of
    /// keys that parsed successfully (so overlays only touch what the
    /// document defined).
    fn parse_toml(text: &str) -> ParsedSettingsToml {
        let mut settings = ClientSettings::default();
        let mut warnings = Vec::new();
        let mut seen: Vec<&'static str> = Vec::new();
        let mut seen_keybinds: Vec<String> = Vec::new();
        let mut section = "";
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim();
                continue;
            }
            let Some((key, raw_value)) = line.split_once('=') else {
                warnings.push(format!("ignored malformed line '{line}'"));
                continue;
            };
            let key = key.trim();
            let value = unquote(raw_value.trim());
            if section == "keys" {
                let Some((slot, canonical)) = settings.keys.field_mut(key) else {
                    warnings.push(format!("unknown key '{key}' in [keys]"));
                    continue;
                };
                // Any canonical input name is accepted, including the empty
                // string and `Unbound` (both mean "fires on nothing") and the
                // mouse/newer key names the legacy writer never produced.
                if value.len() <= 32
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    *slot = normalize_input_name(value);
                    seen.push(canonical);
                } else {
                    invalid_toml_value(key, value, &mut warnings);
                }
                continue;
            }
            if section == "keybinds" {
                let id = unquote(key).trim();
                if id.is_empty() {
                    warnings.push("ignored empty action id in [keybinds]".to_owned());
                    continue;
                }
                let binding = InputBinding::parse(value);
                if let Some(action) = VanillaAction::from_id(id) {
                    settings.set_action_binding(action, binding.as_str());
                } else {
                    settings
                        .extra_keybinds
                        .insert(id.to_owned(), binding.as_str().to_owned());
                }
                seen_keybinds.push(id.to_owned());
                continue;
            }
            if parse_declared_setting_key(&mut settings, key, value, &mut warnings, &mut seen) {
                continue;
            }
            match key {
                "max_fps" => {
                    if value.eq_ignore_ascii_case("unlimited") || value.eq_ignore_ascii_case("none")
                    {
                        settings.max_fps = None;
                        seen.push("max_fps");
                    } else if value.eq_ignore_ascii_case("monitor")
                        || value.eq_ignore_ascii_case("match_monitor")
                    {
                        settings.max_fps = Some(MAX_FPS_MATCH_MONITOR);
                        seen.push("max_fps");
                    } else {
                        match value.parse::<i64>() {
                            Ok(0) => {
                                settings.max_fps = None;
                                seen.push("max_fps");
                            }
                            Ok(v) => {
                                settings.max_fps = Some(clamp_u32(
                                    v,
                                    i64::from(MIN_MAX_FPS),
                                    i64::from(MAX_MAX_FPS),
                                    key,
                                    &mut warnings,
                                ));
                                seen.push("max_fps");
                            }
                            Err(_) => invalid_toml_value(key, value, &mut warnings),
                        }
                    }
                }
                "shader_pack" => match sanitize_shader_selector(value) {
                    Some(v) => {
                        settings.shader_pack = Some(v);
                        seen.push("shader_pack");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "shader_profile" => match sanitize_shader_selector(value) {
                    Some(v) => {
                        settings.shader_profile = Some(v);
                        seen.push("shader_profile");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "report_endpoint" => {
                    if value.is_empty() {
                        // An explicit empty string clears a configured
                        // endpoint, restoring the no-egress default.
                        settings.report_endpoint = None;
                        seen.push("report_endpoint");
                    } else {
                        match parse_report_url(value) {
                            // Fail closed: only allowlisted URLs are stored.
                            Ok(_) => {
                                settings.report_endpoint = Some(value.to_string());
                                seen.push("report_endpoint");
                            }
                            Err(err) => warnings
                                .push(format!("invalid value for '{key}': '{value}' ({err})")),
                        }
                    }
                }
                "minimap_fair_play" => match parse_bool(value) {
                    Some(b) => {
                        // Legacy master switch maps onto the granular
                        // mode: `true` is the pre-granular full lock gate,
                        // `false` leaves minimaps unrestricted.
                        settings.map_fair_play.minimap_fair_play = b;
                        settings.map_fair_play.minimap_mode = if b {
                            HostMinimapMode::FairPlay
                        } else {
                            HostMinimapMode::Unrestricted
                        };
                        seen.push("minimap_fair_play");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "minimap_mode" => match HostMinimapMode::parse(value) {
                    Some(m) => {
                        settings.map_fair_play.minimap_mode = m;
                        settings.map_fair_play.minimap_fair_play =
                            m != HostMinimapMode::Unrestricted;
                        seen.push("minimap_mode");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "allow_entity_radar" => match parse_bool(value) {
                    Some(b) => {
                        // One switch, two spellings — keep the mirror in
                        // sync no matter which the file uses.
                        settings.map_fair_play.allow_entity_radar = b;
                        settings.map_fair_play.allow_mob_radar = b;
                        seen.push("allow_entity_radar");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "allow_mob_radar" => match parse_bool(value) {
                    Some(b) => {
                        settings.map_fair_play.allow_entity_radar = b;
                        settings.map_fair_play.allow_mob_radar = b;
                        seen.push("allow_mob_radar");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "locale" => {
                    if !value.is_empty()
                        && value.len() <= 16
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    {
                        settings.locale = value.to_ascii_lowercase();
                        seen.push("locale");
                    } else {
                        invalid_toml_value(key, value, &mut warnings);
                    }
                }
                "custom_skin_path" => {
                    if value.is_empty() {
                        settings.custom_skin_path = None;
                        seen.push("custom_skin_path");
                    } else if !value.chars().any(|c| c == '"' || c.is_control()) {
                        settings.custom_skin_path = Some(value.to_owned());
                        seen.push("custom_skin_path");
                    } else {
                        invalid_toml_value(key, value, &mut warnings);
                    }
                }
                "skin_model" => match normalize_skin_model(value) {
                    Some(model) => {
                        settings.skin_model = model.to_owned();
                        seen.push("skin_model");
                    }
                    None => invalid_toml_value(key, value, &mut warnings),
                },
                "voice_relay_addr" => {
                    if value.is_empty() {
                        // An explicit empty value clears a configured relay,
                        // restoring "use the server's voice config notice".
                        settings.voice_relay_addr = String::new();
                        seen.push("voice_relay_addr");
                    } else if is_valid_voice_relay_addr(value) {
                        settings.voice_relay_addr = value.to_owned();
                        seen.push("voice_relay_addr");
                    } else {
                        invalid_toml_value(key, value, &mut warnings);
                    }
                }
                other => warnings.push(format!("unknown key '{other}' ignored")),
            }
        }
        ParsedSettingsToml {
            settings,
            warnings,
            seen,
            seen_keybinds,
        }
    }

    /// Import a Vanilla `options.txt` (`key:value` lines) so a migrating
    /// player keeps FOV, render distance, clouds, particles, VSync, smooth
    /// lighting, entity shadows, and the FPS cap. The result is preset
    /// `Custom`; every value is clamped into the supported range.
    ///
    /// Recognized keys: `renderDistance`, `fov` (Vanilla 0..1 slider or
    /// degrees), `particles` (0 all / 1 decreased / 2 minimal),
    /// `renderClouds` (true / fast / false), `enableVsync`, `maxFps`
    /// (260 = unlimited), `ao` (0 off / 1 min / 2 max), `entityShadows`,
    /// `graphicsMode` (0 fast / 1 fancy / 2 fabulous — Fast implies
    /// `smooth_lighting`/`entity_shadows` off unless `ao`/`entityShadows`
    /// override them).
    pub fn import_vanilla_options_txt(text: &str) -> ClientSettings {
        let mut settings = ClientSettings {
            preset: QualityPreset::Custom,
            ..ClientSettings::default()
        };
        settings.apply_vanilla_options_txt(text);
        settings
    }

    /// Merge the recognized keys of a Vanilla `options.txt` into `self`,
    /// leaving fields the file does not carry untouched. Returns whether at
    /// least one recognized key was applied; when any applied, `preset`
    /// becomes [`QualityPreset::Custom`].
    pub fn apply_vanilla_options_txt(&mut self, text: &str) -> bool {
        let mut pairs = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if let Some((key, value)) = line.split_once(':') {
                pairs.push((key.trim(), value.trim()));
            }
        }
        let get = |key: &str| {
            pairs
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| unquote(v))
        };
        let mut applied = false;
        // graphicsMode applies first: Fast graphics turns AO and entity
        // shadows off; explicit ao/entityShadows keys then override.
        if let Some(mode) = get("graphicsMode").and_then(parse_i64) {
            applied = true;
            if mode == 0 {
                self.smooth_lighting = false;
                self.entity_shadows = false;
            }
        }
        if let Some(v) = get("renderDistance").and_then(parse_i64) {
            applied = true;
            self.view_distance =
                v.clamp(i64::from(MIN_VIEW_DISTANCE), i64::from(MAX_VIEW_DISTANCE)) as u8;
        }
        if let Some(raw) = get("fov") {
            // Vanilla stores fov as a 0..1 slider fraction (0.5 = 70 deg);
            // accept plain degrees too so hand-edited files still work.
            if let Ok(v) = raw.parse::<f64>() {
                applied = true;
                let degrees = if v <= 1.5 { 30.0 + 80.0 * v } else { v };
                self.fov =
                    (degrees.round() as i64).clamp(i64::from(MIN_FOV), i64::from(MAX_FOV)) as u8;
            }
        }
        if let Some(v) = get("particles").and_then(parse_i64) {
            applied = true;
            self.particles = match v {
                0 => ParticleLevel::All,
                1 => ParticleLevel::Decreased,
                _ => ParticleLevel::Minimal,
            };
        }
        if let Some(v) = get("renderClouds") {
            applied = true;
            self.clouds = if v.eq_ignore_ascii_case("fast") {
                CloudMode::Fast
            } else if v.eq_ignore_ascii_case("true") {
                CloudMode::Fancy
            } else {
                CloudMode::Off
            };
        }
        if let Some(v) = get("enableVsync") {
            applied = true;
            self.vsync = v.eq_ignore_ascii_case("true");
        }
        if let Some(v) = get("maxFps").and_then(parse_i64) {
            applied = true;
            // Vanilla's slider tops out at 260, which its UI shows as
            // "Unlimited"; megu's own cap now extends to 2000.
            self.max_fps = if v >= VANILLA_OPTIONS_UNLIMITED_FPS {
                None
            } else {
                Some(v.clamp(i64::from(MIN_MAX_FPS), i64::from(MAX_MAX_FPS)) as u32)
            };
        }
        if let Some(v) = get("ao").and_then(parse_i64) {
            applied = true;
            self.smooth_lighting = v != 0;
        }
        if let Some(v) = get("invertYMouse") {
            applied = true;
            self.mouse_invert_y = v.eq_ignore_ascii_case("true");
        }
        if let Some(v) = get("fullscreen") {
            applied = true;
            self.fullscreen = v.eq_ignore_ascii_case("true");
        }
        if let Some(v) = get("guiScale").and_then(parse_i64) {
            applied = true;
            self.gui_scale = v.clamp(0, 4) as u8;
        }
        if let Some(v) = get("gamma").and_then(|v| v.parse::<f64>().ok()) {
            if v.is_finite() {
                applied = true;
                self.gamma_pct = (100.0 + v.clamp(0.0, 1.0) * 100.0).round() as u16;
            }
        }
        if let Some(v) = get("entityShadows") {
            applied = true;
            self.entity_shadows = v.eq_ignore_ascii_case("true");
        }
        // Key binds travel in the same file as `key_<translationKey>` lines,
        // so a migrating player keeps their rebinds as well as their sliders.
        if self.apply_vanilla_options_txt_key_binds(text) > 0 {
            applied = true;
        }
        if applied {
            self.preset = QualityPreset::Custom;
        }
        applied
    }

    /// Apply one `options.txt` document's `key_*` binds only (no graphics
    /// keys), for hosts that merge vanilla key binds without touching the
    /// rest of the profile. Returns how many binds were applied.
    pub fn apply_vanilla_options_txt_key_binds(&mut self, text: &str) -> usize {
        let mut applied = 0usize;
        for line in text.lines() {
            let Some((key, value)) = line.trim().split_once(':') else {
                continue;
            };
            let Some(translation_key) = key.trim().strip_prefix("key_") else {
                continue;
            };
            if self.apply_options_txt_key_bind(translation_key, value.trim()) {
                applied += 1;
            }
        }
        applied
    }
}

/// Outcome of one [`SettingsSaveGuard::flush_if_dirty`] call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsFlush {
    /// Nothing changed since the last write — zero bytes hit the disk.
    Unchanged,
    /// The serialized content differed; the file was written atomically
    /// exactly once.
    Written,
}

// ---------------------------------------------------------------------------
// Rebindable actions
// ---------------------------------------------------------------------------

impl ClientSettings {
    /// The default binding of `action` — the value `Reset` restores. Legacy
    /// actions read [`KeyBindings::default`] so their default has one owner.
    pub fn default_action_binding(action: VanillaAction) -> String {
        if let Some(field) = action.legacy_field() {
            return KeyBindings::default()
                .field_ref(field)
                .unwrap_or(UNBOUND_INPUT)
                .to_owned();
        }
        action
            .declared_default()
            .unwrap_or(UNBOUND_INPUT)
            .to_owned()
    }

    /// The input `action` currently fires on.
    pub fn action_binding(&self, action: VanillaAction) -> String {
        if let Some(field) = action.legacy_field() {
            return self
                .keys
                .field_ref(field)
                .unwrap_or(UNBOUND_INPUT)
                .to_owned();
        }
        self.extra_keybinds
            .get(action.id())
            .map_or_else(|| Self::default_action_binding(action), Clone::clone)
    }

    /// Bind `action` to `input`. [`UNBOUND_INPUT`] is a real binding: the
    /// action then fires on nothing.
    pub fn set_action_binding(&mut self, action: VanillaAction, input: &str) {
        let binding = InputBinding::parse(input);
        if let Some(field) = action.legacy_field() {
            self.keys.set_canonical(field, binding.as_str());
            self.extra_keybinds.remove(action.id());
            return;
        }
        self.extra_keybinds
            .insert(action.id().to_owned(), binding.as_str().to_owned());
    }

    /// Bind an arbitrary mod action (`key.<modid>.<name>`). A vanilla id is
    /// routed to its own slot so it keeps a single owner.
    pub fn set_mod_binding(&mut self, translation_key: &str, input: &str) {
        if let Some(action) = VanillaAction::from_id(translation_key) {
            self.set_action_binding(action, input);
            return;
        }
        let binding = InputBinding::parse(input);
        self.extra_keybinds.insert(
            translation_key.trim().to_owned(),
            binding.as_str().to_owned(),
        );
    }

    /// The input an extra (non-legacy) action is stored on. Vanilla actions
    /// outside the legacy struct answer too; the legacy seventeen use
    /// [`Self::action_binding`].
    pub fn extra_binding(&self, translation_key: &str) -> Option<&str> {
        self.extra_keybinds
            .get(translation_key.trim())
            .map(String::as_str)
    }

    /// Reset one action to its default binding.
    pub fn reset_action_binding(&mut self, action: VanillaAction) {
        self.set_action_binding(action, &Self::default_action_binding(action));
    }

    /// Reset every vanilla and mod binding to its default.
    pub fn reset_all_keybinds(&mut self) {
        self.keys = KeyBindings::default();
        self.extra_keybinds.clear();
    }

    /// Every action a physical input dispatches in `context`.
    ///
    /// Deliberately no `unwrap_or(raw_key)` fallback: an action rebound away
    /// from an input stops answering on it, and an [`UNBOUND_INPUT`] binding
    /// answers nowhere. Multiple actions may share one input — vanilla flags
    /// that as a conflict instead of hiding one binding.
    pub fn actions_for_physical_input(
        &self,
        input: &str,
        context: KeyContext,
    ) -> Vec<BoundAction> {
        let wanted = normalize_input_name(input);
        if wanted == UNBOUND_INPUT {
            return Vec::new();
        }
        let mut actions = Vec::new();
        for action in VanillaAction::all() {
            if !action.context().overlaps(context) {
                continue;
            }
            if normalize_input_name(&self.action_binding(action)) == wanted {
                actions.push(BoundAction::Vanilla(action));
            }
        }
        // A mod `KeyMapping` declares no context of its own here; vanilla's
        // default for one is the in-game domain.
        if KeyContext::InGame.overlaps(context) {
            for (translation_key, binding) in &self.extra_keybinds {
                if VanillaAction::from_id(translation_key).is_some() {
                    continue;
                }
                if normalize_input_name(binding) == wanted {
                    actions.push(BoundAction::Mod {
                        translation_key: translation_key.clone(),
                        mod_id: mod_id_from_translation_key(translation_key),
                    });
                }
            }
        }
        actions
    }

    /// Apply one `options.txt` `key_<translationKey>` → input pair.
    pub fn apply_options_txt_key_bind(&mut self, translation_key: &str, value: &str) -> bool {
        let key = translation_key.trim();
        if key.is_empty() {
            return false;
        }
        let binding = InputBinding::parse(value);
        if let Some(action) = VanillaAction::from_id(key) {
            self.set_action_binding(action, binding.as_str());
        } else {
            self.extra_keybinds
                .insert(key.to_owned(), binding.as_str().to_owned());
        }
        true
    }

    /// The `key_*` lines a vanilla `options.txt` carries for these bindings,
    /// in vanilla's own token spelling (`key_keyboard...`-free form:
    /// `key_<translationKey>:<InputConstants token>`).
    pub fn options_txt_key_binds(&self) -> String {
        let mut out = String::new();
        for action in VanillaAction::all() {
            let token = InputBinding::parse(&self.action_binding(action)).options_token();
            out.push_str(&format!("key_{}:{}\n", action.id(), token));
        }
        for (translation_key, binding) in &self.extra_keybinds {
            let token = InputBinding::parse(binding).options_token();
            out.push_str(&format!("key_{translation_key}:{token}\n"));
        }
        out
    }
}

/// Debounced, dirty-only persistence gate for the settings file
/// (`megu-client.toml`) and any equally serialized blob such as an
/// exported `options.txt`.
///
/// While the player drags sliders or flips toggles, UI code only updates
/// RAM and calls [`SettingsSaveGuard::mark_dirty`] — that path performs
/// zero disk I/O. On settings-screen close or process exit the caller runs
/// [`SettingsSaveGuard::flush_if_dirty`], which serializes once, compares
/// an FNV-1a digest plus byte length against the last content confirmed on
/// disk, and writes atomically (temp file + rename) only when the bytes
/// actually differ. A slider A→B→A roundtrip therefore costs `0 B` of
/// writes, and any number of flushes over identical content costs at most
/// one write total.
#[derive(Clone, Debug, Default)]
pub struct SettingsSaveGuard {
    /// `(fnv1a64, len)` of the last content confirmed on disk — written by
    /// this guard, or read back once on the first dirty flush of a session.
    last_disk: Option<(u64, usize)>,
    /// RAM-only "content may have changed" flag; cleared by every flush.
    dirty: bool,
    /// Lifetime count of atomic file writes performed (telemetry).
    disk_writes: u64,
    /// Lifetime count of dirty flushes skipped because the serialized
    /// bytes were identical to disk (telemetry).
    skipped_writes: u64,
}

impl SettingsSaveGuard {
    /// A clean guard that has never observed the target file.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark that the in-RAM settings may have changed. Pure bookkeeping —
    /// deliberately performs no serialization and no disk I/O, so slider
    /// drag bursts never touch the disk.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Whether [`mark_dirty`](Self::mark_dirty) was called since the last
    /// flush.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Lifetime count of atomic file writes performed (telemetry).
    pub fn disk_writes(&self) -> u64 {
        self.disk_writes
    }

    /// Lifetime count of dirty flushes that performed zero writes because
    /// the serialized bytes matched disk (telemetry).
    pub fn skipped_writes(&self) -> u64 {
        self.skipped_writes
    }

    /// Serialize `settings` once and write `path` only when the bytes
    /// differ from the last content confirmed on disk. Flushes while
    /// [`is_dirty`](Self::is_dirty) is `false` return immediately —
    /// `0 B` written, no serialization. The first dirty flush of a
    /// session reads the existing file once to seed the comparison, so
    /// closing an untouched settings screen never rewrites it.
    pub fn flush_if_dirty(
        &mut self,
        settings: &ClientSettings,
        path: &Path,
    ) -> Result<SettingsFlush, String> {
        if !self.dirty {
            return Ok(SettingsFlush::Unchanged);
        }
        self.flush_bytes_if_dirty(settings.to_toml().as_bytes(), path)
    }

    /// The serialized-bytes core of [`flush_if_dirty`](Self::flush_if_dirty)
    /// for non-TOML payloads (e.g. a generated `options.txt`).
    pub fn flush_bytes_if_dirty(
        &mut self,
        bytes: &[u8],
        path: &Path,
    ) -> Result<SettingsFlush, String> {
        if !self.dirty {
            return Ok(SettingsFlush::Unchanged);
        }
        self.dirty = false;
        let digest = (fnv1a64(bytes), bytes.len());
        let baseline = match self.last_disk {
            Some(known) => Some(known),
            None => std::fs::read(path)
                .ok()
                .map(|on_disk| (fnv1a64(&on_disk), on_disk.len())),
        };
        if baseline == Some(digest) {
            self.last_disk = baseline;
            self.skipped_writes += 1;
            return Ok(SettingsFlush::Unchanged);
        }
        write_atomic(path, bytes)?;
        self.last_disk = Some(digest);
        self.disk_writes += 1;
        Ok(SettingsFlush::Written)
    }
}

/// Write `bytes` to `path` atomically: a sibling `*.tmp` file is written
/// first, then renamed over `path`, so a crash mid-write can never leave a
/// truncated settings file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| format!("settings path {} has no file name", path.display()))?;
    let tmp = path.with_file_name(format!("{}.tmp", file_name.to_string_lossy()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot rename {} to {}: {e}", tmp.display(), path.display())
    })
}

/// Whether `value` is an acceptable `shader_pack`/`shader_profile`
/// selector: non-empty after trimming and free of `..` path-traversal
/// components and of characters that would break the settings file format.
pub fn is_valid_shader_selector(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && !trimmed.chars().any(|c| c == '"' || c.is_control())
        && !trimmed.split(&['/', '\\'][..]).any(|part| part == "..")
}

/// Normalize a `shader_pack`/`shader_profile` selector for the settings
/// file and CLI: trims surrounding whitespace, returning `None` for empty
/// strings or `..` traversal so the caller degrades to built-in rendering
/// (TOML warns and keeps the default; the CLI fails closed).
pub fn sanitize_shader_selector(value: &str) -> Option<String> {
    let trimmed = value.trim();
    is_valid_shader_selector(trimmed).then(|| trimmed.to_owned())
}

/// Longest `voice_relay_addr` the settings file carries. A relay address is a
/// `host:port` (or `[v6]:port`) and never approaches this; the bound keeps a
/// hand-edited line from smuggling an arbitrary document into the field.
const MAX_VOICE_RELAY_ADDR_BYTES: usize = 96;

/// Whether `addr` survives a `megu-client.toml` round trip as one
/// `voice_relay_addr = "..."` value.
///
/// `parse_toml` strips each line from the first `#` (comment), so an address
/// carrying one would come back truncated; a quote or control character would
/// corrupt the quoted token itself. The writer and the parser share this one
/// predicate — including [`MAX_VOICE_RELAY_ADDR_BYTES`] — so nothing is ever
/// written that parsing would drop.
fn is_valid_voice_relay_addr(addr: &str) -> bool {
    !addr.is_empty()
        && addr.len() <= MAX_VOICE_RELAY_ADDR_BYTES
        && !addr.chars().any(|c| c == '"' || c == '#' || c.is_control())
}

fn invalid_toml_value(key: &str, value: &str, warnings: &mut Vec<String>) {
    warnings.push(format!("invalid value for '{key}': '{value}'"));
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn parse_i64(value: &str) -> Option<i64> {
    value.parse::<i64>().ok()
}

fn clamp_u32(value: i64, min: i64, max: i64, key: &str, warnings: &mut Vec<String>) -> u32 {
    clamp_i64(value, min, max, key, warnings) as u32
}

fn clamp_i64(value: i64, min: i64, max: i64, key: &str, warnings: &mut Vec<String>) -> i64 {
    let clamped = value.clamp(min, max);
    if clamped != value {
        warnings.push(format!("'{key}' value {value} clamped to {clamped}"));
    }
    clamped
}

fn clamp_f32(value: f32, min: f32, max: f32, key: &str, warnings: &mut Vec<String>) -> f32 {
    let clamped = value.clamp(min, max);
    if clamped != value {
        warnings.push(format!("'{key}' value {value} clamped to {clamped}"));
    }
    clamped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_fill_every_field_with_valid_lod() {
        for preset in [
            QualityPreset::Fast,
            QualityPreset::Balanced,
            QualityPreset::High,
            QualityPreset::Ultra,
            QualityPreset::Custom,
        ] {
            let s = ClientSettings::from_preset(preset);
            assert_eq!(s.preset, preset);
            assert!((MIN_VIEW_DISTANCE..=MAX_VIEW_DISTANCE).contains(&s.view_distance));
            assert!((MIN_FOV..=MAX_FOV).contains(&s.fov));
            if let Some(fps) = s.max_fps {
                assert!((MIN_MAX_FPS..=MAX_MAX_FPS).contains(&fps));
            }
            if let Some(lod) = s.to_lod_config() {
                assert!(
                    0 <= lod.full_detail_radius
                        && lod.full_detail_radius <= lod.fine_lod_radius
                        && lod.fine_lod_radius <= lod.coarse_lod_radius
                );
            }
            assert_eq!(s.engine_optimizations(), BuiltInOptimizations::ALL_ON);
        }
        // Spot-check the intended flavor differences.
        let fast = ClientSettings::from_preset(QualityPreset::Fast);
        assert_eq!(fast.view_distance, 8);
        assert_eq!(fast.clouds, CloudMode::Fast);
        assert!(!fast.smooth_lighting && !fast.entity_shadows);
        let high = ClientSettings::from_preset(QualityPreset::High);
        assert_eq!(high.view_distance, 16);
        assert_eq!(high.distant_horizon, DistantHorizon::Medium);
        let ultra = ClientSettings::from_preset(QualityPreset::Ultra);
        assert_eq!(ultra.view_distance, MAX_VIEW_DISTANCE);
        assert_eq!(ultra.distant_horizon, DistantHorizon::Far);
        assert_eq!(QualityPreset::parse("ultra"), Some(QualityPreset::Ultra));
    }

    #[test]
    fn lod_config_maps_distant_horizon_onto_radii() {
        let mut s = ClientSettings::default();
        assert_eq!(s.to_lod_config(), None);

        s.distant_horizon = DistantHorizon::Medium;
        let lod = s.to_lod_config().unwrap();
        assert_eq!(lod.full_detail_radius, 12);
        assert_eq!(lod.coarse_lod_radius, 64);
        assert_eq!(lod.fine_lod_radius, (12 + 64) / 2);

        s.view_distance = 32;
        s.distant_horizon = DistantHorizon::Far;
        let lod = s.to_lod_config().unwrap();
        assert_eq!(lod.full_detail_radius, 32);
        assert_eq!(lod.coarse_lod_radius, 128);
        // Ordering invariant survives the widest view distance.
        assert!(lod.full_detail_radius <= lod.fine_lod_radius);
        assert!(lod.fine_lod_radius <= lod.coarse_lod_radius);
    }

    #[test]
    fn toml_round_trip_is_lossless() {
        let mut s = ClientSettings {
            preset: QualityPreset::Custom,
            view_distance: 20,
            distant_horizon: DistantHorizon::Far,
            clouds: CloudMode::Off,
            particles: ParticleLevel::Minimal,
            smooth_lighting: false,
            entity_shadows: false,
            comfort_exposure: false,
            dynamic_lights: true,
            enchantment_glint: false,
            indirect_light_bounce: true,
            directional_shadow_gameplay: true,
            lazy_catchup_gameplay: true,
            lazy_cave_meshing: true,
            fov: 90,
            mouse_sensitivity_pct: 150,
            volume_master: 80,
            volume_music: 55,
            volume_record: 65,
            volume_weather: 70,
            volume_blocks: 95,
            volume_hostile: 60,
            volume_friendly: 40,
            volume_players: 75,
            volume_ambient: 50,
            volume_voice: 85,
            directional_audio: true,
            vsync: false,
            max_fps: Some(144),
            background_fps_limit: 45,
            ram_budget_mib: 6144,
            gpu_backend: RenderBackendPreference::ClassicLowSpec,
            shader_pack: Some("shaderpacks/Complementary.zip".to_owned()),
            shaders_enabled: true,
            builtin_looking_at_hud: false,
            inventory_drag_controls: false,
            builtin_inventory_sort: false,
            zsh_command_bar: false,
            show_support_links: false,
            show_subtitles: false,
            plamo_auto_translation_pack: false,
            compact_debug_hud_enabled: true,
            compact_debug_hud_segments: 0b101_001_011,
            shader_profile: Some("HIGH".to_owned()),
            map_fair_play: HostMapFairPlaySettings {
                minimap_fair_play: true,
                allow_cave_map: false,
                allow_entity_radar: false,
                allow_waypoint_teleport: false,
                minimap_mode: HostMinimapMode::FairPlay,
                allow_mob_radar: false,
                player_radar_scope: HostPlayerRadarScope::None,
            },
            qol: ClientQolSettings {
                max_volume_cap: 0.5,
                max_concurrent_same_sound: 8,
                zoom_divisor: 6.0,
                tool_warn_percent: 25,
                prevent_tool_break: true,
                chat_history_lines: 250,
                retain_chat_on_reconnect: false,
            },
            seamless_qol: ClientSeamlessQolSettings {
                auto_reconnect: true,
                auto_replenish: true,
                quick_stack_nearby: true,
                food_saturation_preview: true,
                shulker_tooltip_peek: false,
                chat_scroll_lock: false,
                toast_notifications: false,
                recipe_overlay_enabled: true,
                seamless_portals: true,
            },
            crash_report_mode: CrashReportMode::AutoCrashOnly,
            report_endpoint: Some("https://reports.example.com/api/report".to_owned()),
            fullscreen: true,
            mouse_invert_y: true,
            gamma_pct: 175,
            gui_scale: 3,
            keys: KeyBindings {
                forward: "KeyI".to_owned(),
                ..KeyBindings::default()
            },
            extra_keybinds: BTreeMap::from([(
                "key.zzzmod.toggle_jetpack".to_owned(),
                "KeyG".to_owned(),
            )]),
            ..ClientSettings::default()
        };
        let text = s.to_toml();
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back, s);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // Unlimited max_fps round-trips through the "unlimited" string.
        s.max_fps = None;
        let (back, warnings) = ClientSettings::from_toml(&s.to_toml());
        assert_eq!(back.max_fps, None);
        assert!(warnings.is_empty());
    }

    #[test]
    fn neutral_qol_keys_write_and_legacy_keys_migrate() {
        let settings = ClientSettings {
            inventory_drag_controls: false,
            compact_debug_hud_enabled: true,
            compact_debug_hud_segments: 0b101_001_011,
            ..ClientSettings::default()
        };
        let text = settings.to_toml();
        assert!(text.contains("inventory_drag_controls = false"));
        assert!(text.contains("compact_debug_hud_enabled = true"));
        assert!(text.contains("compact_debug_hud_segments = 331"));
        assert!(!text.contains("builtin_mouse_tweaks"));
        assert!(!text.contains("mini_hud_enabled"));
        assert!(!text.contains("mini_hud_segments"));
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back, settings);
        assert!(warnings.is_empty(), "{warnings:?}");

        let legacy = "builtin_mouse_tweaks = false\nmini_hud_enabled = true\nmini_hud_segments = 331\n";
        let (migrated, warnings) = ClientSettings::from_toml(legacy);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!migrated.inventory_drag_controls);
        assert!(migrated.compact_debug_hud_enabled);
        assert_eq!(migrated.compact_debug_hud_segments, 0b101_001_011);

        let mut overlaid = ClientSettings::default();
        let warnings = overlaid.apply_toml(legacy);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!overlaid.inventory_drag_controls);
        assert!(overlaid.compact_debug_hud_enabled);
        assert_eq!(overlaid.compact_debug_hud_segments, 0b101_001_011);
    }

    #[test]
    fn seamless_qol_defaults_are_all_opt_in() {
        let q = ClientSeamlessQolSettings::default();
        // Every seamless helper is an explicit opt-in, including the three
        // that used to ship on: vanilla 1.21.1 has no scroll-locked chat,
        // no toast surface, and no shulker tooltip preview.
        assert!(!q.auto_reconnect);
        assert!(!q.auto_replenish);
        assert!(!q.quick_stack_nearby);
        assert!(!q.food_saturation_preview);
        assert!(!q.shulker_tooltip_peek);
        assert!(!q.chat_scroll_lock);
        assert!(!q.toast_notifications);
        assert!(!q.recipe_overlay_enabled);
        assert!(!q.seamless_portals);
    }

    /// `AGENTS.md`: "The default render path is vanilla. Invented/enhanced
    /// visuals are allowed only behind explicit opt-in settings."
    ///
    /// This pins the shipped defaults: every invented QoL/enhanced helper
    /// is off (`false` / `0`), and every genuine vanilla 1.21.1 option keeps
    /// its vanilla value. Both directions still reach the file, so the
    /// helpers stay reachable for a player who asks for them.
    #[test]
    fn default_settings_are_pure_vanilla_opt_in() {
        let s = ClientSettings::default();

        // Invented QoL / enhanced-visual helpers: off out of the box.
        assert!(!s.builtin_inventory_sort, "built-in sorting is opt-in");
        assert!(!s.inventory_drag_controls, "drag controls are opt-in");
        assert!(!s.zsh_command_bar, "the zsh command bar is opt-in");
        assert!(!s.builtin_looking_at_hud, "the Jade-style HUD is opt-in");
        assert!(!s.dynamic_lights, "colored dynamic lights are opt-in");
        assert!(!s.comfort_exposure);
        assert!(!s.indirect_light_bounce);
        assert!(!s.directional_shadow_gameplay);
        assert!(!s.lazy_catchup_gameplay);
        assert!(!s.lazy_cave_meshing);
        assert!(!s.compact_debug_hud_enabled);
        assert!(!s.shaders_enabled);
        assert_eq!(s.shader_pack, None);
        assert_eq!(
            s.qol.tool_warn_percent, 0,
            "vanilla has no low-durability warning overlay"
        );
        assert!(!s.qol.prevent_tool_break);
        assert_eq!(s.qol.chat_history_lines, MIN_CHAT_HISTORY_LINES);
        assert!(!s.qol.retain_chat_on_reconnect);
        assert!(!s.seamless_qol.auto_reconnect);
        assert!(!s.seamless_qol.auto_replenish);
        assert!(!s.seamless_qol.quick_stack_nearby);
        assert!(!s.seamless_qol.food_saturation_preview);
        assert!(!s.seamless_qol.shulker_tooltip_peek);
        assert!(!s.seamless_qol.chat_scroll_lock);
        assert!(!s.seamless_qol.toast_notifications);
        assert!(!s.seamless_qol.recipe_overlay_enabled);
        assert!(
            !s.seamless_qol.seamless_portals,
            "see-through dimension gates are opt-in; vanilla hard-cuts"
        );

        // Genuine vanilla 1.21.1 options keep their exact vanilla values.
        assert_eq!(s.view_distance, DEFAULT_VIEW_DISTANCE);
        assert_eq!(s.distant_horizon, DistantHorizon::Off);
        assert_eq!(s.clouds, CloudMode::Fancy);
        assert_eq!(s.particles, ParticleLevel::All);
        assert!(s.smooth_lighting);
        assert!(s.entity_shadows);
        assert!(s.enchantment_glint);
        assert_eq!(s.fov, DEFAULT_FOV);
        assert_eq!(s.mouse_sensitivity_pct, 100);
        assert_eq!(s.volume_master, 100);
        assert_eq!(s.volume_music, 100);
        assert_eq!(s.volume_blocks, 100);
        assert_eq!(
            s.qol.max_volume_cap, DEFAULT_MAX_VOLUME_CAP,
            "the limiter ships off so vanilla gain is untouched"
        );
        assert_eq!(s.qol.max_volume_cap, 1.0);
        assert!(!s.directional_audio);
        assert!(s.vsync);
        assert_eq!(s.max_fps, None);
        assert_eq!(s.background_fps_limit, DEFAULT_BACKGROUND_FPS_LIMIT);
        assert_eq!(s.gamma_pct, 100);
        assert_eq!(s.gui_scale, 0);
        assert!(!s.fullscreen);
        assert!(!s.mouse_invert_y);

        // The written file states the off defaults and round-trips exactly.
        let text = s.to_toml();
        for line in [
            "builtin_inventory_sort = false",
            "inventory_drag_controls = false",
            "zsh_command_bar = false",
            "dynamic_lights = false",
            "tool_warn_percent = 0",
            "shulker_tooltip_peek = false",
            "chat_scroll_lock = false",
            "toast_notifications = false",
            "seamless_portals = false",
        ] {
            assert!(text.contains(line), "`{line}` must be written: {text}");
        }
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back, s, "the default file round-trips losslessly");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // Explicit opt-in round-trips too, so the helpers stay reachable.
        let opted_in = ClientSettings::from_toml(
            "builtin_inventory_sort = true\n\
             inventory_drag_controls = true\n\
             zsh_command_bar = true\n\
             dynamic_lights = true\n\
             [qol]\n\
             tool_warn_percent = 15\n\
             shulker_tooltip_peek = true\n\
             chat_scroll_lock = true\n\
             toast_notifications = true\n",
        )
        .0;
        assert!(opted_in.builtin_inventory_sort);
        assert!(opted_in.inventory_drag_controls);
        assert!(opted_in.zsh_command_bar);
        assert!(opted_in.dynamic_lights);
        assert_eq!(opted_in.qol.tool_warn_percent, 15);
        assert!(opted_in.seamless_qol.shulker_tooltip_peek);
        assert!(opted_in.seamless_qol.chat_scroll_lock);
        assert!(opted_in.seamless_qol.toast_notifications);
        let (back, warnings) = ClientSettings::from_toml(&opted_in.to_toml());
        assert_eq!(back, opted_in);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[test]
    fn seamless_qol_toml_roundtrip_and_omitted_defaults() {
        let settings = ClientSettings {
            seamless_qol: ClientSeamlessQolSettings {
                auto_reconnect: true,
                auto_replenish: true,
                quick_stack_nearby: true,
                food_saturation_preview: true,
                shulker_tooltip_peek: false,
                chat_scroll_lock: false,
                toast_notifications: false,
                recipe_overlay_enabled: true,
                seamless_portals: true,
            },
            ..ClientSettings::default()
        };
        let text = settings.to_toml();
        assert!(text.contains("[qol]"));
        assert!(text.contains("auto_reconnect = true"));
        assert!(text.contains("food_saturation_preview = true"));
        assert!(text.contains("chat_scroll_lock = false"));

        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back.seamless_qol, settings.seamless_qol);
        assert_eq!(back, settings);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // apply_toml overlays only the keys a file defines.
        let mut s = ClientSettings::default();
        let warnings = s.apply_toml("[qol]\nauto_reconnect = true\ntoast_notifications = false\n");
        assert!(warnings.is_empty());
        assert!(s.seamless_qol.auto_reconnect);
        assert!(!s.seamless_qol.toast_notifications);
        assert!(!s.seamless_qol.auto_replenish, "undefined keys keep defaults");
        assert!(!s.seamless_qol.shulker_tooltip_peek);

        // Files written before the seamless keys existed parse clean.
        let (legacy, warnings) = ClientSettings::from_toml("[qol]\nmax_volume_cap = 0.5\n");
        assert_eq!(legacy.seamless_qol, ClientSeamlessQolSettings::default());
        assert!(warnings.is_empty());

        // Non-boolean junk warns and falls back to the default.
        let (parsed, warnings) = ClientSettings::from_toml("[qol]\nauto_reconnect = \"yes\"\n");
        assert!(!parsed.seamless_qol.auto_reconnect);
        assert!(!warnings.is_empty());
    }

    /// Built-in module #6 (Seamless Portals) is an explicit opt-in: the
    /// shipped default keeps vanilla 1.21.1's own hard-cut portal
    /// transition, the key round-trips through TOML both ways, and a file
    /// written before the key existed keeps reading `false`.
    #[test]
    fn seamless_portals_is_opt_in_and_round_trips_through_toml() {
        assert!(!ClientSeamlessQolSettings::default().seamless_portals);
        assert!(!ClientSettings::default().seamless_qol.seamless_portals);

        // The written `[qol]` table states the vanilla default explicitly.
        assert!(ClientSettings::default()
            .to_toml()
            .contains("seamless_portals = false"));

        // Opting in parses and survives a write/read cycle.
        let (opted_in, warnings) = ClientSettings::from_toml("[qol]\nseamless_portals = true\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(opted_in.seamless_qol.seamless_portals);
        let (back, warnings) = ClientSettings::from_toml(&opted_in.to_toml());
        assert_eq!(back, opted_in);
        assert!(warnings.is_empty(), "{warnings:?}");

        // `apply_toml` overlays the key without touching its neighbours,
        // and a pre-existing file that never mentions it stays vanilla.
        let mut s = ClientSettings::default();
        assert!(s.apply_toml("[qol]\nseamless_portals = true\n").is_empty());
        assert!(s.seamless_qol.seamless_portals);
        let mut untouched = ClientSettings::default();
        assert!(untouched
            .apply_toml("[qol]\nrecipe_overlay_enabled = true\n")
            .is_empty());
        assert!(!untouched.seamless_qol.seamless_portals);

        // Non-boolean junk warns and falls back to the vanilla default.
        let (parsed, warnings) = ClientSettings::from_toml("[qol]\nseamless_portals = \"yes\"\n");
        assert!(!parsed.seamless_qol.seamless_portals);
        assert!(!warnings.is_empty());
    }

    #[test]
    fn ram_budget_mib_defaults_auto_and_overlays_cleanly() {
        // Files written before the key existed stay valid and read Auto.
        let (s, warnings) = ClientSettings::from_toml("view_distance = 20\n");
        assert_eq!(s.ram_budget_mib, 0);
        assert!(warnings.is_empty());

        // Explicit budgets parse, clamp, and overlay via apply_toml.
        let (s, warnings) = ClientSettings::from_toml("ram_budget_mib = 4096\n");
        assert_eq!(s.ram_budget_mib, 4096);
        assert!(warnings.is_empty(), "{warnings:?}");
        let (s, warnings) = ClientSettings::from_toml("ram_budget_mib = -4\n");
        assert_eq!(s.ram_budget_mib, 0);
        assert!(!warnings.is_empty());
        let mut s = ClientSettings::default();
        s.apply_toml("ram_budget_mib = 2048\n");
        assert_eq!(s.ram_budget_mib, 2048);
    }

    #[test]
    fn gpu_backend_toml_roundtrip_defaults_and_fails_gracefully() {
        // Every token round-trips losslessly through to_toml/from_toml.
        for backend in [
            RenderBackendPreference::Auto,
            RenderBackendPreference::MeshShader,
            RenderBackendPreference::ComputeIndirect,
            RenderBackendPreference::ClassicLowSpec,
            RenderBackendPreference::Classic,
        ] {
            let s = ClientSettings {
                gpu_backend: backend,
                ..ClientSettings::default()
            };
            let (back, warnings) = ClientSettings::from_toml(&s.to_toml());
            assert_eq!(back, s, "{backend:?}");
            assert_eq!(back.gpu_backend, backend);
            assert!(warnings.is_empty(), "{backend:?}: {warnings:?}");
        }

        // Files written before the key existed stay valid and default to
        // Auto (backward compatible).
        let (s, warnings) = ClientSettings::from_toml("view_distance = 20\n");
        assert_eq!(s.gpu_backend, RenderBackendPreference::Auto);
        assert!(warnings.is_empty());

        // An unrecognized value warns and keeps the default, like every
        // other named-option key.
        let (s, warnings) = ClientSettings::from_toml("gpu_backend = \"vulkan\"\n");
        assert_eq!(s.gpu_backend, RenderBackendPreference::Auto);
        assert!(warnings.iter().any(|w| w.contains("gpu_backend")));

        // apply_toml overlays only the keys a file defines.
        let mut s = ClientSettings::from_preset(QualityPreset::Fast);
        s.apply_toml("gpu_backend = \"classic-low-spec\"\n");
        assert_eq!(s.gpu_backend, RenderBackendPreference::ClassicLowSpec);
        assert_eq!(s.preset, QualityPreset::Fast);
    }

    #[test]
    fn lighting_comfort_settings_default_parse_and_round_trip() {
        // Vanilla defaults: the invented lighting terms are off, so a
        // player who never opened the settings sees vanilla shading. The
        // opt-in shadow-light gameplay toggle is off for the same reason.
        // `enchantment_glint` is the one true vanilla 1.21.1 lighting
        // switch here, so it stays on.
        let s = ClientSettings::default();
        assert!(!s.comfort_exposure);
        assert!(!s.dynamic_lights);
        assert!(s.enchantment_glint);
        assert!(!s.indirect_light_bounce);
        assert!(!s.directional_shadow_gameplay);
        assert!(!s.lazy_catchup_gameplay);
        assert!(!s.lazy_cave_meshing);

        // Files written before these keys existed keep the defaults.
        let (s, warnings) = ClientSettings::from_toml("view_distance = 20\n");
        assert!(warnings.is_empty());
        assert!(!s.comfort_exposure);
        assert!(!s.dynamic_lights);
        assert!(s.enchantment_glint);
        assert!(!s.indirect_light_bounce);
        assert!(!s.directional_shadow_gameplay);
        assert!(!s.lazy_catchup_gameplay);
        assert!(!s.lazy_cave_meshing);

        // Explicit values parse in both directions and round-trip, so the
        // enhancements stay reachable for a player who asked for them.
        let (s, warnings) = ClientSettings::from_toml(
            "comfort_exposure = true\n\
             dynamic_lights = true\n\
             enchantment_glint = false\n\
             indirect_light_bounce = true\n\
             directional_shadow_gameplay = true\n\
             lazy_catchup_gameplay = true\n\
             lazy_cave_meshing = true\n",
        );
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!(s.comfort_exposure);
        assert!(s.dynamic_lights);
        assert!(!s.enchantment_glint);
        assert!(s.indirect_light_bounce);
        assert!(s.directional_shadow_gameplay);
        assert!(s.lazy_catchup_gameplay);
        assert!(s.lazy_cave_meshing);
        let (back, warnings) = ClientSettings::from_toml(&s.to_toml());
        assert_eq!(back, s);
        assert!(warnings.is_empty());

        // apply_toml overlays only the keys a file defines.
        let mut s = ClientSettings::default();
        s.apply_toml(
            "directional_shadow_gameplay = true\nlazy_catchup_gameplay = true\ncomfort_exposure = true\n",
        );
        assert!(s.directional_shadow_gameplay);
        assert!(s.lazy_catchup_gameplay);
        assert!(s.comfort_exposure);
        assert!(!s.dynamic_lights);
        assert!(s.enchantment_glint);
        assert!(!s.indirect_light_bounce);
    }

    #[test]
    fn from_toml_clamps_and_warns_gracefully() {
        let text = "\
            preset = \"ludicrous\"\n\
            view_distance = 99\n\
            fov = 0\n\
            max_fps = 5\n\
            bogus_key = 1\n\
            vsync = maybe\n\
            smooth_lighting = false\n";
        let (s, warnings) = ClientSettings::from_toml(text);
        assert_eq!(s.view_distance, MAX_VIEW_DISTANCE);
        assert_eq!(s.fov, MIN_FOV);
        assert_eq!(s.max_fps, Some(MIN_MAX_FPS));
        assert!(warnings.iter().any(|w| w.contains("max_fps")));
        assert!(!s.smooth_lighting);
        // preset/vsync stay default on invalid input.
        assert_eq!(s.preset, QualityPreset::Balanced);
        assert!(s.vsync);
        assert!(warnings.iter().any(|w| w.contains("bogus_key")));
        assert!(warnings.iter().any(|w| w.contains("view_distance")));
        assert!(warnings.iter().any(|w| w.contains("'fov'")));
        assert!(warnings.iter().any(|w| w.contains("preset")));
        assert!(warnings.iter().any(|w| w.contains("vsync")));
    }

    #[test]
    fn vanilla_options_txt_import_maps_all_keys() {
        let options = "\
            version:3465\n\
            ao:2\n\
            fov:0.5\n\
            enableVsync:false\n\
            maxFps:144\n\
            renderClouds:\"fast\"\n\
            graphicsMode:1\n\
            particles:1\n\
            entityShadows:false\n\
            renderDistance:16\n";
        let s = ClientSettings::import_vanilla_options_txt(options);
        assert_eq!(s.preset, QualityPreset::Custom);
        assert_eq!(s.view_distance, 16);
        assert_eq!(s.fov, 70);
        assert!(!s.vsync);
        assert_eq!(s.max_fps, Some(144));
        assert_eq!(s.clouds, CloudMode::Fast);
        assert_eq!(s.particles, ParticleLevel::Decreased);
        assert!(s.smooth_lighting); // ao:2 => max smooth lighting
        assert!(!s.entity_shadows);
    }

    #[test]
    fn vanilla_import_clamps_and_handles_unlimited() {
        let s = ClientSettings::import_vanilla_options_txt(
            "renderDistance:64\nfov:1.0\nmaxFps:260\nparticles:2\n\
             renderClouds:false\ngraphicsMode:0\n",
        );
        assert_eq!(s.view_distance, MAX_VIEW_DISTANCE);
        assert_eq!(s.fov, MAX_FOV);
        assert_eq!(s.max_fps, None);
        assert_eq!(s.particles, ParticleLevel::Minimal);
        assert_eq!(s.clouds, CloudMode::Off);
        // Fast graphics disables AO and shadows.
        assert!(!s.smooth_lighting && !s.entity_shadows);
    }

    #[test]
    fn vanilla_import_missing_keys_keep_defaults() {
        let s = ClientSettings::import_vanilla_options_txt("fov:90\n");
        // Values above 1.5 are treated as degrees directly.
        assert_eq!(s.fov, 90);
        assert_eq!(s.view_distance, DEFAULT_VIEW_DISTANCE);
        assert!(s.vsync);
        assert_eq!(s.clouds, CloudMode::Fancy);
    }

    #[test]
    fn apply_toml_overlays_only_defined_keys() {
        let mut s = ClientSettings::from_preset(QualityPreset::Fast);
        let warnings = s.apply_toml("view_distance = 20\nfov = 95\nbogus = 1\n");
        assert_eq!(s.view_distance, 20);
        assert_eq!(s.fov, 95);
        // Untouched keys keep the preset's values.
        assert_eq!(s.clouds, CloudMode::Fast);
        assert_eq!(s.particles, ParticleLevel::Decreased);
        assert!(!s.smooth_lighting);
        // The file defined no preset key, so the base preset stays.
        assert_eq!(s.preset, QualityPreset::Fast);
        assert!(warnings.iter().any(|w| w.contains("bogus")));
    }

    #[test]
    fn apply_vanilla_options_txt_overlays_and_marks_custom() {
        let mut s = ClientSettings::from_preset(QualityPreset::High);
        assert!(s.apply_vanilla_options_txt("fov:0.5\nrenderDistance:7\n"));
        assert_eq!(s.fov, 70);
        assert_eq!(s.view_distance, 7);
        // High preset values survive for keys the file does not carry.
        assert_eq!(s.distant_horizon, DistantHorizon::Medium);
        assert_eq!(s.preset, QualityPreset::Custom);

        let mut s = ClientSettings::from_preset(QualityPreset::Fast);
        // A file with no recognized keys changes nothing and keeps the preset.
        assert!(!s.apply_vanilla_options_txt("version:3465\ntitleUpdateIndex:0\n"));
        assert_eq!(s.preset, QualityPreset::Fast);
    }

    #[test]
    fn write_toml_round_trips_through_from_toml() {
        let dir = std::env::temp_dir().join(format!("megu-settings-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nested/out.toml");
        let s = ClientSettings::from_preset(QualityPreset::Ultra);
        s.write_toml(&path).expect("write_toml creates parents");
        let text = std::fs::read_to_string(&path).expect("read back");
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back, s);
        assert!(warnings.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -----------------------------------------------------------------------
    // Generic rebindable input model
    // -----------------------------------------------------------------------

    #[test]
    fn glfw_codes_names_and_options_tokens_share_one_input_space() {
        assert_eq!(glfw_keycode_to_input_name(87), "KeyW");
        assert_eq!(glfw_keycode_to_input_name(71), "KeyG");
        assert_eq!(glfw_keycode_to_input_name(32), "Space");
        assert_eq!(glfw_keycode_to_input_name(49), "Digit1");
        assert_eq!(glfw_keycode_to_input_name(290), "F1");
        assert_eq!(glfw_keycode_to_input_name(340), "ShiftLeft");
        assert_eq!(glfw_keycode_to_input_name(-1), UNBOUND_INPUT);
        assert_eq!(input_name_to_glfw_code("key.keyboard.g"), Some(71));
        assert_eq!(input_name_to_glfw_code("KeyW"), Some(87));
        assert_eq!(input_name_to_glfw_code("MouseLeft"), None);
        assert_eq!(InputBinding::from_glfw_code(71).options_token(), "key.keyboard.g");
        assert_eq!(InputBinding::parse("key.mouse.4").as_str(), "Mouse4");
        assert_eq!(InputBinding::parse("key.mouse.4").kind(), InputKind::MouseButton);
        assert_eq!(InputBinding::parse("w").as_str(), "KeyW");
        assert_eq!(InputBinding::parse("space").as_str(), "Space");
        assert_eq!(InputBinding::parse("").kind(), InputKind::Unbound);
        assert_eq!(InputBinding::parse("").as_str(), UNBOUND_INPUT);
        assert_eq!(options_txt_key_to_input_name("key.keyboard.unknown"), UNBOUND_INPUT);
        assert_eq!(options_txt_key_to_input_name("key.keyboard.w"), "KeyW");
        assert_eq!(options_txt_key_to_input_name("key.mouse.left"), "MouseLeft");
        // Contexts only overlap inside one domain, or through Universal.
        assert!(KeyContext::Universal.overlaps(KeyContext::Gui));
        assert!(KeyContext::InGame.overlaps(KeyContext::InGame));
        assert!(!KeyContext::InGame.overlaps(KeyContext::Gui));
    }

    #[test]
    fn rebinding_forward_kills_the_ghost_key() {
        let mut settings = ClientSettings::default();
        assert_eq!(
            settings.actions_for_physical_input("KeyW", KeyContext::InGame),
            vec![BoundAction::Vanilla(VanillaAction::Forward)]
        );
        settings.set_action_binding(VanillaAction::Forward, "KeyI");
        assert_eq!(settings.keys.forward, "KeyI");
        assert!(
            settings
                .actions_for_physical_input("KeyW", KeyContext::InGame)
                .is_empty(),
            "the abandoned physical key must dispatch nothing"
        );
        assert_eq!(
            settings.actions_for_physical_input("KeyI", KeyContext::InGame),
            vec![BoundAction::Vanilla(VanillaAction::Forward)]
        );
        // The default is unchanged, so Reset has something to restore.
        assert_eq!(
            ClientSettings::default_action_binding(VanillaAction::Forward),
            "KeyW"
        );
        settings.reset_action_binding(VanillaAction::Forward);
        assert_eq!(settings.keys.forward, "KeyW");
    }

    #[test]
    fn unbound_action_never_dispatches_and_never_conflicts() {
        let mut settings = ClientSettings::default();
        settings.set_action_binding(VanillaAction::Jump, "");
        assert_eq!(settings.keys.jump, UNBOUND_INPUT);
        for context in [
            KeyContext::InGame,
            KeyContext::Gui,
            KeyContext::Universal,
        ] {
            assert!(settings.actions_for_physical_input("Space", context).is_empty());
            assert!(settings
                .actions_for_physical_input(UNBOUND_INPUT, context)
                .is_empty());
        }
        // A rebind onto `Space` from elsewhere still works.
        settings.set_action_binding(VanillaAction::Sprint, "Space");
        assert_eq!(
            settings.actions_for_physical_input("Space", KeyContext::InGame),
            vec![BoundAction::Vanilla(VanillaAction::Sprint)]
        );
    }

    #[test]
    fn mouse_bindings_and_mod_keybinds_round_trip_through_the_file() {
        let mut settings = ClientSettings::default();
        settings.set_action_binding(VanillaAction::Attack, "Mouse4");
        assert_eq!(settings.action_binding(VanillaAction::Attack), "Mouse4");
        assert_eq!(settings.extra_binding("key.attack"), Some("Mouse4"));
        assert!(settings
            .actions_for_physical_input("MouseLeft", KeyContext::InGame)
            .is_empty());
        assert_eq!(
            settings.actions_for_physical_input("Mouse4", KeyContext::InGame),
            vec![BoundAction::Vanilla(VanillaAction::Attack)]
        );
        // A mod keybind is arbitrary data, not a known mod id.
        settings.set_mod_binding("key.zzzmod.toggle_jetpack", "KeyG");
        let text = settings.to_toml();
        assert!(text.contains("[keybinds]"), "{text}");
        assert!(
            text.contains("\"key.zzzmod.toggle_jetpack\" = \"KeyG\""),
            "{text}"
        );
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(back, settings);
        assert_eq!(back.extra_binding("key.zzzmod.toggle_jetpack"), Some("KeyG"));
        assert_eq!(
            back.actions_for_physical_input("KeyG", KeyContext::InGame),
            vec![BoundAction::Mod {
                translation_key: "key.zzzmod.toggle_jetpack".to_owned(),
                mod_id: "zzzmod".to_owned(),
            }]
        );
        // Overlaying a document only touches the ids it defines.
        let mut overlaid = ClientSettings::default();
        let warnings = overlaid.apply_toml("[keybinds]\n\"key.zzzmod.toggle_jetpack\" = \"KeyH\"\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            overlaid.extra_binding("key.zzzmod.toggle_jetpack"),
            Some("KeyH")
        );
        assert_eq!(overlaid.keys.forward, "KeyW", "undefined binds keep values");

        let mut reset = settings.clone();
        reset.reset_all_keybinds();
        assert_eq!(reset.action_binding(VanillaAction::Attack), "MouseLeft");
        assert_eq!(reset.extra_binding("key.zzzmod.toggle_jetpack"), None);
        assert_eq!(reset.keys.forward, "KeyW");
    }

    #[test]
    fn vanilla_action_set_covers_hotbar_and_options_txt_binds() {
        let settings = ClientSettings::default();
        assert_eq!(settings.action_binding(VanillaAction::Hotbar3), "Digit3");
        assert_eq!(settings.action_binding(VanillaAction::PlayerList), "Tab");
        assert_eq!(settings.action_binding(VanillaAction::UseItem), "MouseRight");
        assert_eq!(
            settings.action_binding(VanillaAction::SpectatorOutlines),
            UNBOUND_INPUT
        );
        assert_eq!(VanillaAction::from_id("key.pickItem"), Some(VanillaAction::PickBlock));
        assert_eq!(VanillaAction::from_id("key.zzzmod.fly"), None);
        assert_eq!(VanillaAction::Forward.category(), KeyCategory::Movement);
        assert_eq!(VanillaAction::Forward.legacy_field(), Some("keys.forward"));

        let text = settings.options_txt_key_binds();
        assert!(text.contains("key_key.forward:key.keyboard.w"), "{text}");
        assert!(text.contains("key_key.hotbar.3:key.keyboard.3"), "{text}");
        assert!(text.contains("key_key.pickItem:key.mouse.middle"), "{text}");
        assert!(
            text.contains("key_key.smoothCamera:key.keyboard.unknown"),
            "{text}"
        );

        let mut imported = ClientSettings::from_preset(QualityPreset::Fast);
        assert!(imported.apply_vanilla_options_txt(&text));
        assert_eq!(imported.keys.forward, "KeyW");
        assert_eq!(imported.preset, QualityPreset::Custom);

        // A file that rebinds, including a mod key, lands verbatim.
        let mut rebound = ClientSettings::default();
        assert!(rebound.apply_vanilla_options_txt(
            "key_key.forward:key.keyboard.i\nkey_key.zzzmod.boost:key.mouse.5\n"
        ));
        assert_eq!(rebound.keys.forward, "KeyI");
        assert_eq!(rebound.extra_binding("key.zzzmod.boost"), Some("Mouse5"));
        assert_eq!(
            rebound.actions_for_physical_input("Mouse5", KeyContext::InGame),
            vec![BoundAction::Mod {
                translation_key: "key.zzzmod.boost".to_owned(),
                mod_id: "zzzmod".to_owned(),
            }]
        );

        // Vanilla keys keep their own namespace; mod keys expose theirs.
        assert_eq!(mod_id_from_translation_key("key.hotbar.1"), "minecraft");
        assert_eq!(mod_id_from_translation_key("key.forward"), "minecraft");
        assert_eq!(
            mod_id_from_translation_key("key.categories.movement"),
            "minecraft"
        );
        assert_eq!(mod_id_from_translation_key("key.zzzmod.fly"), "zzzmod");
    }

    #[test]
    fn visual_locale_smooth_zoom_and_skin_fields_round_trip_toml() {
        let mut settings = ClientSettings::default();
        settings.visual.preset = ClientVisualPreset::MeguNatural;
        settings.visual.blocks_and_skins_3d = true;
        settings.visual.world_effects = true;
        settings.visual.world_effects_detail.water_splash = false;
        settings.visual.world_effects_detail.cold_breath = false;
        settings.visual.spatial_audio_3d = true;
        settings.visual.camera_micro_motion = true;
        settings.visual.cubic_3d_flora = true;
        settings.visual.cubic_3d_blocks = true;
        settings.visual.hybrid_cubic_clouds = true;
        settings.visual.stellar_night_sky = true;
        settings.locale = "ja_jp".to_owned();
        settings.smooth_zoom = true;
        settings.custom_skin_path = Some("/home/alice/skins/megumin.png".to_owned());
        settings.skin_model = "slim".to_owned();

        let toml = settings.to_toml();
        let (parsed, warnings) = ClientSettings::from_toml(&toml);
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(parsed.visual, settings.visual);
        assert_eq!(parsed.locale, "ja_jp");
        assert!(parsed.smooth_zoom);
        assert_eq!(
            parsed.custom_skin_path.as_deref(),
            Some("/home/alice/skins/megumin.png")
        );
        assert_eq!(parsed.skin_model, "slim");

        // Backwards compatibility: an older TOML without the new keys keeps defaults.
        let (legacy, legacy_warnings) = ClientSettings::from_toml("view_distance = 10\n");
        assert!(legacy_warnings.is_empty());
        assert_eq!(legacy.visual, ClientVisualSettings::default());
        assert_eq!(legacy.locale, "en_us");
        assert!(!legacy.smooth_zoom);
        assert_eq!(legacy.custom_skin_path, None);
        assert_eq!(legacy.skin_model, "auto");
    }

    /// Proximity voice is opt-in: every switch defaults to "off" (except the
    /// push-to-talk mode, which is the safe transmit default), the written file
    /// advertises no relay endpoint while unset, and an opt-in round-trips
    /// losslessly — including clearing a configured address.
    #[test]
    fn proximity_voice_settings_are_opt_in_and_round_trip() {
        let defaults = ClientSettings::default();
        assert!(
            !defaults.proximity_voice_enabled,
            "vanilla has no voice chat: proximity voice stays opt-in"
        );
        assert!(
            defaults.voice_push_to_talk,
            "the safe transmit mode is push-to-talk"
        );
        assert!(!defaults.voice_mic_muted);
        assert!(!defaults.voice_whisper);
        assert!(
            defaults.voice_relay_addr.is_empty(),
            "the default file configures no voice relay"
        );

        let text = defaults.to_toml();
        for line in [
            "proximity_voice_enabled = false",
            "voice_push_to_talk = true",
            "voice_mic_muted = false",
            "voice_whisper = false",
        ] {
            assert!(text.contains(line), "`{line}` must be written: {text}");
        }
        assert!(
            !text.contains("voice_relay_addr"),
            "an unset relay address writes no endpoint: {text}"
        );
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back, defaults, "the default file round-trips losslessly");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // Opting in persists every field, and the address survives the trip.
        let opt_in = ClientSettings {
            proximity_voice_enabled: true,
            voice_push_to_talk: false,
            voice_mic_muted: true,
            voice_whisper: true,
            voice_relay_addr: "voice.example.org:25566".to_owned(),
            ..ClientSettings::default()
        };
        let text = opt_in.to_toml();
        assert!(text.contains("voice_relay_addr = \"voice.example.org:25566\""));
        let (back, warnings) = ClientSettings::from_toml(&text);
        assert_eq!(back, opt_in, "the opt-in file round-trips losslessly");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // An explicit empty value clears a configured relay back to the
        // server-advertised endpoint; a malformed one warns and is ignored.
        let top_level_cleared = text.replace(
            "voice_relay_addr = \"voice.example.org:25566\"\n",
            "voice_relay_addr = \"voice.example.org:25566\"\nvoice_relay_addr = \"\"\n",
        );
        let (cleared, warnings) = ClientSettings::from_toml(&top_level_cleared);
        assert!(
            cleared.voice_relay_addr.is_empty(),
            "an empty address clears the configured relay"
        );
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        let (bad, warnings) =
            ClientSettings::from_toml("voice_relay_addr = \"has \\\"quote\\\" and\\ncontrol\"\n");
        assert!(
            bad.voice_relay_addr.is_empty(),
            "a malformed address never reaches the field"
        );
        assert!(
            warnings.iter().any(|w| w.contains("voice_relay_addr")),
            "a malformed address must warn: {warnings:?}"
        );

        // A file written before these keys existed keeps every default.
        let (legacy, warnings) = ClientSettings::from_toml("view_distance = 10\n");
        assert!(warnings.is_empty());
        assert!(!legacy.proximity_voice_enabled);
        assert!(legacy.voice_push_to_talk);
        assert!(legacy.voice_relay_addr.is_empty());

        // `apply_toml` overlays only the voice keys the document defines.
        let mut overlaid = ClientSettings {
            voice_relay_addr: "keep.example.org:1".to_owned(),
            ..ClientSettings::default()
        };
        let warnings = overlaid.apply_toml("proximity_voice_enabled = true\nvoice_whisper = true\n");
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert!(overlaid.proximity_voice_enabled);
        assert!(overlaid.voice_whisper);
        assert!(overlaid.voice_push_to_talk, "an undefined key keeps its value");
        assert_eq!(
            overlaid.voice_relay_addr, "keep.example.org:1",
            "an undefined address is not cleared"
        );

        // The writer and the parser share one predicate: a value the line format
        // cannot carry is neither written back out nor adopted from a file, so a
        // hand-edited document can never smuggle in an unrepresentable address.
        let long_addr = "a".repeat(MAX_VOICE_RELAY_ADDR_BYTES + 1);
        for hostile in [
            "relay.example.org#1:25566",
            "relay.example.org\t:25566",
            long_addr.as_str(),
        ] {
            let mut attempted = ClientSettings {
                voice_relay_addr: hostile.to_owned(),
                ..ClientSettings::default()
            };
            assert!(
                !attempted.to_toml().contains("voice_relay_addr"),
                "`{hostile}` must never be written"
            );
            let line = format!("voice_relay_addr = \"{hostile}\"\n");
            let (parsed, warnings) = ClientSettings::from_toml(&line);
            assert!(
                parsed.voice_relay_addr.is_empty(),
                "`{hostile}` must never be adopted"
            );
            assert!(
                warnings.iter().any(|w| w.contains("voice_relay_addr")),
                "`{hostile}` must warn: {warnings:?}"
            );
            let warnings = attempted.apply_toml(&line);
            assert!(warnings.iter().any(|w| w.contains("voice_relay_addr")));
            assert_eq!(
                attempted.voice_relay_addr, hostile,
                "an invalid overlay leaves the configured address alone"
            );
        }
        // A real `host:port` fits, so the guard never blocks a legitimate relay.
        assert!(is_valid_voice_relay_addr("voice.example.org:25566"));
        assert!(is_valid_voice_relay_addr("[::1]:25566"));
    }
}
