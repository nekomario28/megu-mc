// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 `Options` (`fgs`) fields owned by the five options
//! sub-screens this client implements — `SkinCustomizationScreen` (`fri`),
//! `OnlineOptionsScreen` (`frf`), `ChatOptionsScreen` (`frb`),
//! `AccessibilityOptionsScreen` (`fra`) and `TelemetryInfoScreen` (`fsz`).
//!
//! Every field mirrors the shipped `Options` default and carries the same
//! `options.txt` key and serialized shape `fgs$3` writes through each
//! option's codec, so a vanilla `options.txt` round-trips through Megu
//! unchanged. Two accessibility entries deliberately live outside this bag
//! because Megu already owns their state: `menuBackgroundBlurriness` is
//! [`crate::state::VideoSettings::menu_background_blurriness`] and
//! `showSubtitles` is [`crate::state::QolSettings::show_subtitles`]; the
//! [`crate::state::UiSettings`] codec helpers alias them.
//!
//! Bytecode citations (megu-1.21.1.jar, vineflower):
//! * `fgs` field declarations — defaults, slider ranges and caption
//!   formatting (`options.percent_value` / `options.pixel_value` /
//!   `options.generic_value`).
//! * `fgs.av`/`fgs.aw` — the `options.txt` load/save key list.
//! * `fri.m`, `frf.a`, `frb.a`, `fra.a`, `fsz.aT_` — screen membership and
//!   order (this module does not encode order; `layout.rs` does).
//! * `cmy` — `PlayerModelPart` enum order and `1 << ordinal` bitmask.
//! * `cmv`/`fgq`/`btg` — the enum codecs behind `chatVisibility`,
//!   `narrator` and `mainHand`.

use std::collections::{BTreeMap, HashMap};

use crate::state::{AudioSettings, UiLang, UiSettings, format_vanilla_translation, tr};

/// `Options.chatVisibility` (`cmv`): `0` Shown, `1` Commands Only,
/// `2` Hidden. Serialized as the bare enum id (`Codec.INT.xmap`).
pub const CHAT_VISIBILITY_SHOWN: u8 = 0;
pub const CHAT_VISIBILITY_COMMANDS: u8 = 1;
pub const CHAT_VISIBILITY_HIDDEN: u8 = 2;

/// `Options.narrator` (`fgq`): `0` OFF, `1` Narrates All, `2` Narrates
/// Chat, `3` Narrates System. Serialized as the bare enum id.
pub const NARRATOR_OFF: u8 = 0;
pub const NARRATOR_ALL: u8 = 1;
pub const NARRATOR_CHAT: u8 = 2;
pub const NARRATOR_SYSTEM: u8 = 3;

/// `Options.attackIndicator` (`ffx`): `0` OFF, `1` CROSSHAIR (the
/// `fgs.<init>` default — it passes `ffx.b`), `2` HOTBAR. Serialized as
/// the bare enum id, exactly like `chatVisibility`.
pub const ATTACK_INDICATOR_OFF: u8 = 0;
pub const ATTACK_INDICATOR_CROSSHAIR: u8 = 1;
pub const ATTACK_INDICATOR_HOTBAR: u8 = 2;
/// Every `ffx` constant in declaration order.
pub const ATTACK_INDICATOR_ALL: [u8; 3] = [
    ATTACK_INDICATOR_OFF,
    ATTACK_INDICATOR_CROSSHAIR,
    ATTACK_INDICATOR_HOTBAR,
];

/// `Options.particles` (`fgt`): `0` ALL (`fgs.<init>` default — `fgt.a`),
/// `1` DECREASED, `2` MINIMAL. The two trailing constants are the same
/// order vanilla's `Fancy`/`Minimal` cycle uses.
pub const PARTICLES_ALL: u8 = 0;
pub const PARTICLES_DECREASED: u8 = 1;
pub const PARTICLES_MINIMAL: u8 = 2;

/// `Options.graphicsMode`: `0` Fast, `1` Fancy (`Fast`/`Fancy`/`Fabulous!`
/// is the shipped order and `Fancy` the shipped default), `2` Fabulous!.
/// Serialized as the bare enum id like `particles`, so a vanilla
/// `options.txt` keeps its shape.
pub const GRAPHICS_MODE_FAST: u8 = 0;
pub const GRAPHICS_MODE_FANCY: u8 = 1;
pub const GRAPHICS_MODE_FABULOUS: u8 = 2;

/// `Options.prioritizeChunkUpdates` (`fgv`): `0` NONE, `1`
/// PLAYER_AFFECTED, `2` NEARBY.
pub const PRIORITIZE_CHUNK_UPDATES_NONE: u8 = 0;
pub const PRIORITIZE_CHUNK_UPDATES_PLAYER_AFFECTED: u8 = 1;
pub const PRIORITIZE_CHUNK_UPDATES_NEARBY: u8 = 2;

/// `Options.simulationDistance`/`mipmapLevels`/`biomeBlendRadius` int
/// ranges, straight from the `fgr.f(min, max, …)` constructor calls in
/// `fgs.<init>`.
pub const SIMULATION_DISTANCE_RANGE: (u8, u8) = (5, 32);
pub const MIPMAP_LEVELS_RANGE: (u8, u8) = (0, 4);
pub const BIOME_BLEND_RADIUS_RANGE: (u8, u8) = (0, 7);
/// `options.entityDistanceScaling`'s `Codec.doubleRange(0.5, 5.0)`.
pub const ENTITY_DISTANCE_SCALING_RANGE: (f64, f64) = (0.5, 5.0);
/// `options.mouseWheelSensitivity`'s `Codec.doubleRange(0.0, 2.0)` after
/// the `-200..=100` int range is mapped through `fgs.c(int)`.
pub const MOUSE_WHEEL_SENSITIVITY_RANGE: (f64, f64) = (0.0, 2.0);

/// `Options.aG()`: vanilla seeds `japaneseGlyphVariants` from
/// `Locale.getDefault().getLanguage().equalsIgnoreCase("ja")`. A fresh
/// bag answers the same question about the current OS locale rather than
/// hardcoding `false`, so a Japanese host starts where vanilla would.
pub fn default_japanese_glyph_variants() -> bool {
    std::env::var("LANG")
        .or_else(|_| std::env::var("LC_ALL"))
        .or_else(|_| std::env::var("LC_MESSAGES"))
        .map(|value| {
            value
                .split(['.', '_', '-'])
                .next()
                .is_some_and(|language| language.eq_ignore_ascii_case("ja"))
        })
        .unwrap_or(false)
}

/// `PlayerModelPart` (`cmy`) declaration order — the same order
/// `SkinCustomizationScreen` lists its toggles and the bit positions
/// `Options.ax()` ORs into the `client_information` model bitmask.
pub const MODEL_PART_ORDER: [&str; 7] = [
    "cape",
    "jacket",
    "left_sleeve",
    "right_sleeve",
    "left_pants_leg",
    "right_pants_leg",
    "hat",
];

/// `fin.a(double)` — `chatWidth` slider fraction to pixels
/// (`Mth.floor(d * 280 + 40)`, range `40..=320`).
pub fn chat_width_px(chat_width: f64) -> i32 {
    (chat_width * 280.0 + 40.0).floor() as i32
}

/// `fin.b(double)` — `chatHeight*` slider fraction to pixels
/// (`Mth.floor(d * 160 + 20)`, range `20..=180`).
pub fn chat_height_px(chat_height: f64) -> i32 {
    (chat_height * 160.0 + 20.0).floor() as i32
}

/// `fin.i()` — the shipped `chatHeightUnfocused` default
/// (`70 / (fin.b(1) - 20)` = `0.4375`).
pub const CHAT_HEIGHT_UNFOCUSED_DEFAULT: f64 = 0.4375;

/// The `client_information` (`aqh`/`ClientInformation`) fields the five
/// screens can change, in the shape `megu_client::protocol` encodes.
/// `view_distance` stays with the session layer — it is not an option.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VanillaClientInformation {
    /// `options.lang` — vanilla sends the raw locale id (`en_us`, `ja_jp`).
    pub language: String,
    /// `chatVisibility` varint (`cmv` id).
    pub chat_visibility: i32,
    /// `chatColors` bool.
    pub chat_colors: bool,
    /// `modelCustomisation` bitmask: bit `i` is `MODEL_PART_ORDER[i]`.
    pub skin_parts: u8,
    /// `mainHand` varint (`btg` id: `0` left, `1` right).
    pub main_hand: i32,
    /// `enableTextFiltering` — vanilla reads the server's
    /// `enforcesSecureChat`; Megu has no such gate, stays `false`.
    pub enable_text_filtering: bool,
    /// `allowServerListing` bool.
    pub allow_server_listings: bool,
}

impl Default for VanillaClientInformation {
    /// The values `build_client_information` hardcoded before this lane:
    /// `en_us`, chat shown, colors on, every model part, right hand,
    /// listings allowed.
    fn default() -> Self {
        Self {
            language: "en_us".to_string(),
            chat_visibility: i32::from(CHAT_VISIBILITY_SHOWN),
            chat_colors: true,
            skin_parts: 0x7f,
            main_hand: 1,
            enable_text_filtering: false,
            allow_server_listings: true,
        }
    }
}

/// Every `Options` field the five sub-screens own, with shipped defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct VanillaOptions {
    // -- SkinCustomizationScreen (`fri`) ---------------------------------
    /// `modelPart_*` toggles in [`MODEL_PART_ORDER`]; all on by default
    /// (`EnumSet.allOf(PlayerModelPart)`).
    pub model_parts: [bool; 7],
    /// `options.mainHand` (`btg`): `true` = Right (default), `false` = Left.
    pub main_hand_right: bool,

    // -- OnlineOptionsScreen (`frf`) --------------------------------------
    /// `options.realmsNotifications` (`br`), default `true`.
    pub realms_notifications: bool,
    /// `options.allowServerListing` (`bt`), default `true`.
    pub allow_server_listing: bool,

    // -- ChatOptionsScreen (`frb`) ----------------------------------------
    /// `options.chat.visibility` (`aF`/`cmv`), default Shown.
    pub chat_visibility: u8,
    /// `options.chat.color` (`bh`), default `true`.
    pub chat_colors: bool,
    /// `options.chat.links` (`bi`), default `true`.
    pub chat_links: bool,
    /// `options.chat.links.prompt` (`bj`), default `true`.
    pub chat_links_prompt: bool,
    /// `options.chat.opacity` (`aG`), `0.0..=1.0`, default `1.0`.
    pub chat_opacity: f64,
    /// `options.accessibility.text_background_opacity` (`aL`), default `0.5`.
    pub text_background_opacity: f64,
    /// `options.chat.scale` (`aS`), `0.0..=1.0` (`0` = off), default `1.0`.
    pub chat_scale: f64,
    /// `options.chat.line_spacing` (`aH`), `0.0..=1.0`, default `0.0`.
    pub chat_line_spacing: f64,
    /// `options.chat.delay_instant` (`aW`), `0.0..=6.0` seconds in `0.1`
    /// steps, default `0.0`.
    pub chat_delay: f64,
    /// `options.chat.width` (`aT`), `0.0..=1.0` → [`chat_width_px`].
    pub chat_width: f64,
    /// `options.chat.height.focused` (`aV`), `0.0..=1.0`.
    pub chat_height_focused: f64,
    /// `options.chat.height.unfocused` (`aU`), default
    /// [`CHAT_HEIGHT_UNFOCUSED_DEFAULT`].
    pub chat_height_unfocused: f64,
    /// `options.narrator` (`ci`/`fgq`), default OFF.
    pub narrator: u8,
    /// `options.autoSuggestCommands` (`bg`), default `true`.
    pub auto_suggest_commands: bool,
    /// `options.hideMatchedNames` (`bJ`), default `true`.
    pub hide_matched_names: bool,
    /// `options.reducedDebugInfo`, default `false`.
    pub reduced_debug_info: bool,
    /// `options.onlyShowSecureChat` (`bM`), default `false`.
    pub only_show_secure_chat: bool,

    // -- AccessibilityOptionsScreen (`fra`) -------------------------------
    /// `options.accessibility.high_contrast` (`aO`), default `false`.
    pub high_contrast: bool,
    /// `options.autoJump` (`be`), default `false`.
    pub auto_jump: bool,
    /// `options.accessibility.text_background` (`bA`) — serialized as
    /// `backgroundForChatOnly`; `true` shows the background behind chat
    /// only, `false` everywhere. Default `true`.
    pub background_for_chat_only: bool,
    /// `options.notifications.display_time` (`aY`), `0.5..=10.0` in `0.1`
    /// steps, default `1.0`.
    pub notifications_display_time: f64,
    /// `options.viewBobbing` (`bD`), default `true`.
    pub view_bobbing: bool,
    /// `options.toggleCrouch` (`bG`), default `false`.
    pub toggle_crouch: bool,
    /// `options.toggleSprint` (`bH`), default `false`.
    pub toggle_sprint: bool,
    /// `options.screenEffectScale` (`bT`), `0.0..=1.0`, default `1.0`.
    pub screen_effect_scale: f64,
    /// `options.fovEffectScale` (`bV`), `0.0..=1.0`, default `1.0`.
    pub fov_effect_scale: f64,
    /// `options.darknessEffectScale` (`bX`), `0.0..=1.0`, default `1.0`.
    pub darkness_effect_scale: f64,
    /// `options.damageTiltStrength` (`cd`), `0.0..=1.0`, default `1.0`.
    pub damage_tilt_strength: f64,
    /// `options.glintSpeed` (`bZ`), `0.0..=1.0`, default `0.5`.
    pub glint_speed: f64,
    /// `options.glintStrength` (`cb`), `0.0..=1.0`, default `0.75`.
    pub glint_strength: f64,
    /// `options.hideLightningFlashes` (`am`), default `false`.
    pub hide_lightning_flashes: bool,
    /// `options.darkMojangStudiosBackgroundColor` (`ak`), default `false`.
    pub dark_mojang_studios_background: bool,
    /// `options.accessibility.panorama_speed` (`aM`), `0.0..=1.0`,
    /// default `1.0`.
    pub panorama_scroll_speed: f64,
    /// `options.hideSplashTexts` (`ao`), default `false`.
    pub hide_splash_texts: bool,
    /// `options.accessibility.narrator_hotkey` (`aP`), default `true`.
    pub narrator_hotkey: bool,

    // -- VideoSettingsScreen (`frl`) rows this bag owns --------------------
    /// `options.graphicsMode`: `0` Fast, `1` Fancy (vanilla default —
    /// [`GRAPHICS_MODE_FANCY`]), `2` Fabulous!. Vanilla keeps this knob
    /// orthogonal to every other video option, so the Megu presets never
    /// move it on their own.
    pub graphics_mode: u8,
    /// `options.attackIndicator` (`ffx`): `0` OFF, `1` CROSSHAIR (vanilla
    /// default — `fgs.<init>` passes `ffx.b`), `2` HOTBAR.
    pub attack_indicator: u8,
    /// `options.particles` (`fgt`): `0` ALL (default — `fgt.a`),
    /// `1` DECREASED, `2` MINIMAL.
    pub particles: u8,
    /// `options.simulationDistance` (`fgr$f(5, 16|32, false)`, default 12).
    pub simulation_distance: u8,
    /// `options.entityDistanceScaling` (`fgr$f(2, 20)` mapped onto the
    /// `doubleRange(0.5, 5.0)` codec), default `1.0`.
    pub entity_distance_scaling: f64,
    /// `options.mipmapLevels` (`fgr$f(0, 4)`, default 4).
    pub mipmap_levels: u8,
    /// `options.biomeBlendRadius` (`fgr$f(0, 7, false)`, default 2).
    pub biome_blend_radius: u8,
    /// `options.prioritizeChunkUpdates` (`fgv`): `0` NONE (default),
    /// `1` PLAYER_AFFECTED, `2` NEARBY.
    pub prioritize_chunk_updates: u8,
    /// `options.autosaveIndicator`, default `true`.
    pub show_autosave_indicator: bool,

    // -- ControlsScreen (`frm`) rows this bag owns ------------------------
    /// `options.operatorItemsTab`, default `false`.
    pub operator_items_tab: bool,
    /// `options.rawMouseInput`, default `true`.
    pub raw_mouse_input: bool,
    /// `options.mouseWheelSensitivity` — the vanilla slider runs a
    /// `-200..=100` int range mapped onto `0.0..=2.0` doubles with
    /// `1.0` (100 %) the default; stored here as the multiplier itself.
    pub mouse_wheel_sensitivity: f64,
    /// `options.discrete_mouse_scroll`, default `false`.
    pub discrete_mouse_scroll: bool,

    // -- LanguageSelectScreen (`frk`) rows this bag owns ------------------
    /// `options.forceUnicodeFont`, default `false`.
    pub force_unicode_font: bool,
    /// `options.japaneseGlyphVariants`. Vanilla seeds this from
    /// `Options.aG()` — `Locale.getDefault().getLanguage().equals("ja")`
    /// — so a fresh bag inherits the OS answer instead of a fixed value.
    pub japanese_glyph_variants: bool,

    // -- SoundOptionsScreen (`frj`, `options.directionalAudio`) -----------
    /// `options.directionalAudio` (`fgr.a("options.directionalAudio",
    /// …, iconst_0, …)`), default `false`.
    pub directional_audio: bool,

    // -- TelemetryInfoScreen (`fsz`, option `bR`) --------------------------
    /// `options.telemetry.button` (`telemetryOptInExtra`), default `false`.
    /// Only meaningful when the build collects optional telemetry.
    pub telemetry_opt_in_extra: bool,
}

impl Default for VanillaOptions {
    fn default() -> Self {
        Self {
            model_parts: [true; 7],
            main_hand_right: true,
            realms_notifications: true,
            allow_server_listing: true,
            chat_visibility: CHAT_VISIBILITY_SHOWN,
            chat_colors: true,
            chat_links: true,
            chat_links_prompt: true,
            chat_opacity: 1.0,
            text_background_opacity: 0.5,
            chat_scale: 1.0,
            chat_line_spacing: 0.0,
            chat_delay: 0.0,
            chat_width: 1.0,
            chat_height_focused: 1.0,
            chat_height_unfocused: CHAT_HEIGHT_UNFOCUSED_DEFAULT,
            narrator: NARRATOR_OFF,
            auto_suggest_commands: true,
            hide_matched_names: true,
            reduced_debug_info: false,
            only_show_secure_chat: false,
            high_contrast: false,
            auto_jump: false,
            background_for_chat_only: true,
            notifications_display_time: 1.0,
            view_bobbing: true,
            toggle_crouch: false,
            toggle_sprint: false,
            screen_effect_scale: 1.0,
            fov_effect_scale: 1.0,
            darkness_effect_scale: 1.0,
            damage_tilt_strength: 1.0,
            glint_speed: 0.5,
            glint_strength: 0.75,
            hide_lightning_flashes: false,
            dark_mojang_studios_background: false,
            panorama_scroll_speed: 1.0,
            hide_splash_texts: false,
            narrator_hotkey: true,
            attack_indicator: ATTACK_INDICATOR_CROSSHAIR,
            graphics_mode: GRAPHICS_MODE_FANCY,
            particles: PARTICLES_ALL,
            simulation_distance: 12,
            entity_distance_scaling: 1.0,
            mipmap_levels: 4,
            biome_blend_radius: 2,
            prioritize_chunk_updates: PRIORITIZE_CHUNK_UPDATES_NONE,
            show_autosave_indicator: true,
            operator_items_tab: false,
            raw_mouse_input: true,
            mouse_wheel_sensitivity: 1.0,
            discrete_mouse_scroll: false,
            force_unicode_font: false,
            japanese_glyph_variants: default_japanese_glyph_variants(),
            directional_audio: false,
            telemetry_opt_in_extra: false,
        }
    }
}

// `f64` fields keep `Eq` a marker impl: every stored value is clamped to
// a finite range by the codec/cycle paths, so reflexive equality holds.
impl Eq for VanillaOptions {}

impl VanillaOptions {
    /// `Options.ax()`'s model-part bitmask: bit `i` set when
    /// `MODEL_PART_ORDER[i]` is enabled (`cmy.a()` = `1 << ordinal`).
    pub fn skin_parts_bitmask(&self) -> u8 {
        let mut bits = 0u8;
        for (i, enabled) in self.model_parts.iter().enumerate() {
            if *enabled {
                bits |= 1 << i;
            }
        }
        bits
    }

    /// The `client_information` fields this bag owns. `language` and
    /// `enable_text_filtering` are supplied by the caller — they are not
    /// options on these screens.
    pub fn client_information(&self, language: &str) -> VanillaClientInformation {
        VanillaClientInformation {
            language: language.to_string(),
            chat_visibility: i32::from(self.chat_visibility.min(2)),
            chat_colors: self.chat_colors,
            skin_parts: self.skin_parts_bitmask(),
            main_hand: i32::from(self.main_hand_right),
            enable_text_filtering: false,
            allow_server_listings: self.allow_server_listing,
        }
    }

    /// Apply every recognized `key:value` pair from a vanilla
    /// `options.txt`. Returns `true` when at least one owned key was
    /// applied; unknown keys are ignored (vanilla's own loader skips
    /// them the same way). Values accept the exact codec output plus the
    /// lenient forms hand-edited files use (unquoted strings, `0:name`
    /// enum pairs, bare ints for doubles).
    pub fn apply_options_txt(&mut self, text: &str) -> bool {
        let mut applied = false;
        for line in text.lines() {
            let line = line.trim();
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            applied |= self.apply_pair(key.trim(), value.trim());
        }
        applied
    }

    /// One `key:value` line; `false` when `key` is not owned here.
    fn apply_pair(&mut self, key: &str, raw: &str) -> bool {
        let value = unquote(raw);
        macro_rules! boolean {
            ($field:ident, $name:literal) => {
                if key == $name {
                    self.$field = parse_bool(value);
                    return true;
                }
            };
        }
        macro_rules! double {
            ($field:ident, $name:literal) => {
                if key == $name {
                    if let Some(v) = parse_f64(value) {
                        self.$field = v;
                        return true;
                    }
                }
            };
        }
        macro_rules! int_enum {
            ($field:ident, $name:literal, $max:expr) => {
                if key == $name {
                    if let Some(v) = parse_u32(value) {
                        self.$field = (v as u8).min($max);
                        return true;
                    }
                }
            };
        }
        for (i, part) in MODEL_PART_ORDER.iter().enumerate() {
            if key == format!("modelPart_{part}") {
                self.model_parts[i] = parse_bool(value);
                return true;
            }
        }
        if key == "mainHand" {
            // `btg` codec: `"left"`/`"right"` (JSON-quoted in the file).
            self.main_hand_right = !value.eq_ignore_ascii_case("left");
            return true;
        }
        boolean!(realms_notifications, "realmsNotifications");
        boolean!(allow_server_listing, "allowServerListing");
        int_enum!(chat_visibility, "chatVisibility", 2);
        boolean!(chat_colors, "chatColors");
        boolean!(chat_links, "chatLinks");
        boolean!(chat_links_prompt, "chatLinksPrompt");
        double!(chat_opacity, "chatOpacity");
        double!(text_background_opacity, "textBackgroundOpacity");
        double!(chat_scale, "chatScale");
        double!(chat_line_spacing, "chatLineSpacing");
        double!(chat_delay, "chatDelay");
        double!(chat_width, "chatWidth");
        double!(chat_height_focused, "chatHeightFocused");
        double!(chat_height_unfocused, "chatHeightUnfocused");
        int_enum!(narrator, "narrator", 3);
        boolean!(auto_suggest_commands, "autoSuggestions");
        boolean!(hide_matched_names, "hideMatchedNames");
        boolean!(reduced_debug_info, "reducedDebugInfo");
        boolean!(only_show_secure_chat, "onlyShowSecureChat");
        boolean!(high_contrast, "highContrast");
        boolean!(auto_jump, "autoJump");
        boolean!(background_for_chat_only, "backgroundForChatOnly");
        double!(notifications_display_time, "notificationDisplayTime");
        boolean!(view_bobbing, "bobView");
        boolean!(toggle_crouch, "toggleCrouch");
        boolean!(toggle_sprint, "toggleSprint");
        double!(screen_effect_scale, "screenEffectScale");
        double!(fov_effect_scale, "fovEffectScale");
        double!(darkness_effect_scale, "darknessEffectScale");
        double!(damage_tilt_strength, "damageTiltStrength");
        double!(glint_speed, "glintSpeed");
        double!(glint_strength, "glintStrength");
        boolean!(hide_lightning_flashes, "hideLightningFlashes");
        boolean!(
            dark_mojang_studios_background,
            "darkMojangStudiosBackground"
        );
        double!(panorama_scroll_speed, "panoramaScrollSpeed");
        boolean!(hide_splash_texts, "hideSplashTexts");
        boolean!(narrator_hotkey, "narratorHotkey");
        int_enum!(attack_indicator, "attackIndicator", 2);
        int_enum!(graphics_mode, "graphicsMode", 2);
        int_enum!(particles, "particles", 2);
        int_enum!(simulation_distance, "simulationDistance", 32);
        double!(entity_distance_scaling, "entityDistanceScaling");
        int_enum!(mipmap_levels, "mipmapLevels", 4);
        int_enum!(biome_blend_radius, "biomeBlendRadius", 7);
        int_enum!(prioritize_chunk_updates, "prioritizeChunkUpdates", 2);
        boolean!(show_autosave_indicator, "autosaveIndicator");
        boolean!(operator_items_tab, "operatorItemsTab");
        boolean!(raw_mouse_input, "rawMouseInput");
        double!(mouse_wheel_sensitivity, "mouseWheelSensitivity");
        boolean!(discrete_mouse_scroll, "discrete_mouse_scroll");
        boolean!(force_unicode_font, "forceUnicodeFont");
        boolean!(japanese_glyph_variants, "japaneseGlyphVariants");
        boolean!(directional_audio, "directionalAudio");
        boolean!(telemetry_opt_in_extra, "telemetryOptInExtra");
        false
    }

    /// This bag's `options.txt` lines in vanilla's save order
    /// (`fgs.aw`/`fgs$3`): `key:value` with codec-shaped values —
    /// booleans `true`/`false`, doubles via JSON number formatting,
    /// int-enums bare, `mainHand` a quoted string.
    pub fn options_txt_lines(&self) -> Vec<(String, String)> {
        let mut out = Vec::with_capacity(48);
        for (i, part) in MODEL_PART_ORDER.iter().enumerate() {
            out.push((format!("modelPart_{part}"), bool_str(self.model_parts[i])));
        }
        out.push((
            "mainHand".into(),
            format!(
                "\"{}\"",
                if self.main_hand_right {
                    "right"
                } else {
                    "left"
                }
            ),
        ));
        out.push((
            "realmsNotifications".into(),
            bool_str(self.realms_notifications),
        ));
        out.push((
            "allowServerListing".into(),
            bool_str(self.allow_server_listing),
        ));
        out.push((
            "chatVisibility".into(),
            self.chat_visibility.min(2).to_string(),
        ));
        out.push(("chatColors".into(), bool_str(self.chat_colors)));
        out.push(("chatLinks".into(), bool_str(self.chat_links)));
        out.push(("chatLinksPrompt".into(), bool_str(self.chat_links_prompt)));
        out.push(("chatOpacity".into(), json_f64(self.chat_opacity)));
        out.push((
            "textBackgroundOpacity".into(),
            json_f64(self.text_background_opacity),
        ));
        out.push(("chatScale".into(), json_f64(self.chat_scale)));
        out.push(("chatLineSpacing".into(), json_f64(self.chat_line_spacing)));
        out.push(("chatDelay".into(), json_f64(self.chat_delay)));
        out.push(("chatWidth".into(), json_f64(self.chat_width)));
        out.push((
            "chatHeightFocused".into(),
            json_f64(self.chat_height_focused),
        ));
        out.push((
            "chatHeightUnfocused".into(),
            json_f64(self.chat_height_unfocused),
        ));
        out.push(("narrator".into(), self.narrator.min(3).to_string()));
        out.push((
            "autoSuggestions".into(),
            bool_str(self.auto_suggest_commands),
        ));
        out.push(("hideMatchedNames".into(), bool_str(self.hide_matched_names)));
        out.push(("reducedDebugInfo".into(), bool_str(self.reduced_debug_info)));
        out.push((
            "onlyShowSecureChat".into(),
            bool_str(self.only_show_secure_chat),
        ));
        out.push(("highContrast".into(), bool_str(self.high_contrast)));
        out.push(("autoJump".into(), bool_str(self.auto_jump)));
        out.push((
            "backgroundForChatOnly".into(),
            bool_str(self.background_for_chat_only),
        ));
        out.push((
            "notificationDisplayTime".into(),
            json_f64(self.notifications_display_time),
        ));
        out.push(("bobView".into(), bool_str(self.view_bobbing)));
        out.push(("toggleCrouch".into(), bool_str(self.toggle_crouch)));
        out.push(("toggleSprint".into(), bool_str(self.toggle_sprint)));
        out.push((
            "screenEffectScale".into(),
            json_f64(self.screen_effect_scale),
        ));
        out.push(("fovEffectScale".into(), json_f64(self.fov_effect_scale)));
        out.push((
            "darknessEffectScale".into(),
            json_f64(self.darkness_effect_scale),
        ));
        out.push((
            "damageTiltStrength".into(),
            json_f64(self.damage_tilt_strength),
        ));
        out.push(("glintSpeed".into(), json_f64(self.glint_speed)));
        out.push(("glintStrength".into(), json_f64(self.glint_strength)));
        out.push((
            "hideLightningFlashes".into(),
            bool_str(self.hide_lightning_flashes),
        ));
        out.push((
            "darkMojangStudiosBackground".into(),
            bool_str(self.dark_mojang_studios_background),
        ));
        out.push((
            "panoramaScrollSpeed".into(),
            json_f64(self.panorama_scroll_speed),
        ));
        out.push(("hideSplashTexts".into(), bool_str(self.hide_splash_texts)));
        out.push(("narratorHotkey".into(), bool_str(self.narrator_hotkey)));
        out.push((
            "graphicsMode".into(),
            self.graphics_mode.min(2).to_string(),
        ));
        out.push((
            "attackIndicator".into(),
            self.attack_indicator.min(2).to_string(),
        ));
        out.push(("particles".into(), self.particles.min(2).to_string()));
        out.push((
            "simulationDistance".into(),
            self.simulation_distance
                .clamp(SIMULATION_DISTANCE_RANGE.0, SIMULATION_DISTANCE_RANGE.1)
                .to_string(),
        ));
        out.push((
            "entityDistanceScaling".into(),
            json_f64(self.entity_distance_scaling),
        ));
        out.push((
            "mipmapLevels".into(),
            self.mipmap_levels.clamp(0, 4).to_string(),
        ));
        out.push((
            "biomeBlendRadius".into(),
            self.biome_blend_radius.clamp(0, 7).to_string(),
        ));
        out.push((
            "prioritizeChunkUpdates".into(),
            self.prioritize_chunk_updates.min(2).to_string(),
        ));
        out.push((
            "autosaveIndicator".into(),
            bool_str(self.show_autosave_indicator),
        ));
        out.push((
            "operatorItemsTab".into(),
            bool_str(self.operator_items_tab),
        ));
        out.push(("rawMouseInput".into(), bool_str(self.raw_mouse_input)));
        out.push((
            "mouseWheelSensitivity".into(),
            json_f64(self.mouse_wheel_sensitivity),
        ));
        out.push((
            "discrete_mouse_scroll".into(),
            bool_str(self.discrete_mouse_scroll),
        ));
        out.push((
            "forceUnicodeFont".into(),
            bool_str(self.force_unicode_font),
        ));
        out.push((
            "japaneseGlyphVariants".into(),
            bool_str(self.japanese_glyph_variants),
        ));
        out.push((
            "directionalAudio".into(),
            bool_str(self.directional_audio),
        ));
        out.push((
            "telemetryOptInExtra".into(),
            bool_str(self.telemetry_opt_in_extra),
        ));
        out
    }

    /// Merge this bag's lines into an existing `options.txt` body,
    /// replacing owned keys in place and appending missing ones — the
    /// same preserve-everything-else contract
    /// `persist_resource_pack_stack` uses for `resourcePacks`.
    pub fn merge_options_txt(&self, existing: &str) -> String {
        let owned: BTreeMap<String, String> = self.options_txt_lines().into_iter().collect();
        let mut seen = std::collections::BTreeSet::new();
        let mut lines: Vec<String> = Vec::new();
        for line in existing.lines() {
            let key = line.split_once(':').map(|(k, _)| k.trim().to_string());
            match key {
                Some(k) if owned.contains_key(&k) => {
                    if seen.insert(k.clone()) {
                        lines.push(format!("{k}:{}", owned[&k]));
                    }
                    // Vanilla writes each key once; drop duplicates.
                }
                _ => lines.push(line.to_string()),
            }
        }
        for (key, value) in owned {
            if !seen.contains(&key) {
                lines.push(format!("{key}:{value}"));
            }
        }
        let mut body = lines.join("\n");
        body.push('\n');
        body
    }
}

// ---------------------------------------------------------------------------
// Megu extension keys on the sound screen — opt-in proximity voice
// ---------------------------------------------------------------------------

/// `options.txt` key of the opt-in `Proximity Voice` (`VCR1`) switch.
///
/// These three keys are **Megu extensions**, not vanilla `fgs` options, so
/// they live beside [`VanillaOptions`] instead of inside it: a vanilla
/// `options.txt` carries none of them and the player state falls back to
/// [`AudioSettings::default`]'s `false` / `true` / `false`. Vanilla's own
/// loader ignores keys it does not know, so writing them keeps the file
/// readable by a stock 1.21.1 client.
pub const MEGU_PROXIMITY_VOICE_KEY: &str = "meguProximityVoice";
/// `options.txt` key of the `Voice Mode` row — `true` Push-to-Talk.
pub const MEGU_VOICE_PTT_KEY: &str = "meguVoicePtt";
/// `options.txt` key of the `Microphone` row — `true` muted.
pub const MEGU_VOICE_MUTED_KEY: &str = "meguVoiceMuted";

/// The proximity-voice lines an `options.txt` save writes, in row order.
pub fn megu_voice_options_txt_lines(audio: &AudioSettings) -> Vec<(String, String)> {
    vec![
        (
            MEGU_PROXIMITY_VOICE_KEY.into(),
            bool_str(audio.proximity_voice_enabled),
        ),
        (MEGU_VOICE_PTT_KEY.into(), bool_str(audio.voice_push_to_talk)),
        (MEGU_VOICE_MUTED_KEY.into(), bool_str(audio.voice_mic_muted)),
    ]
}

/// Apply one `key:value` pair to `audio`. Returns `false` when `key` is not
/// one of the three Megu voice keys, so an unknown key stays ignored
/// exactly like a vanilla loader ignores it.
pub fn apply_megu_voice_pair(audio: &mut AudioSettings, key: &str, raw: &str) -> bool {
    let value = parse_bool(unquote(raw));
    match key {
        MEGU_PROXIMITY_VOICE_KEY => audio.proximity_voice_enabled = value,
        MEGU_VOICE_PTT_KEY => audio.voice_push_to_talk = value,
        MEGU_VOICE_MUTED_KEY => audio.voice_mic_muted = value,
        _ => return false,
    }
    true
}

fn bool_str(v: bool) -> String {
    if v {
        "true".into()
    } else {
        "false".into()
    }
}

/// Gson `JsonPrimitive(double).toString()` shape: always a decimal
/// point, shortest round-trip digits (`1.0`, `0.44366191676144415`).
fn json_f64(v: f64) -> String {
    if v.fract() == 0.0 && v.is_finite() {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

/// Strip the JSON quotes `Gson.toJson` adds around string codec values
/// (`mainHand:"right"`).
fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

fn parse_bool(value: &str) -> bool {
    value.eq_ignore_ascii_case("true")
}

/// Double parse accepting `N`, `N.N`, and the `index:name` shape some
/// enum options wore in older files — only the leading number counts.
fn parse_f64(value: &str) -> Option<f64> {
    let head: String = value
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '+' || *c == '.')
        .collect();
    head.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_u32(value: &str) -> Option<u32> {
    let head: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
    head.parse::<u32>().ok()
}

// ---------------------------------------------------------------------------
// Widget model — one `150×20` `OptionsList` cell per variant
// ---------------------------------------------------------------------------

/// Identifies one vanilla options row on the five sub-screens. `layout.rs`
/// paints `WidgetId::VanillaOpt(opt)` cells; `UiState` dispatches clicks and
/// keyboard adjusts through [`Self::apply_activation`] /
/// [`Self::adjust`]. Rows that alias state Megu already owns
/// (`ShowSubtitles` → `qol.show_subtitles`,
/// `MenuBackgroundBlurriness` → `video.menu_background_blurriness`) write
/// through to those fields so the option has exactly one source of truth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VanillaOpt {
    /// `SkinCustomizationScreen` model-part toggle; `0..=6` indexes
    /// [`MODEL_PART_ORDER`].
    SkinPart(usize),
    /// `options.mainHand` cycle (Left / Right).
    MainHand,
    /// `options.realmsNotifications`.
    RealmsNotifications,
    /// `options.allowServerListing`.
    AllowServerListing,
    /// `options.chat.visibility` cycle (Shown / Commands Only / Hidden).
    ChatVisibility,
    /// `options.chat.color`.
    ChatColors,
    /// `options.chat.links`.
    ChatLinks,
    /// `options.chat.links.prompt`.
    ChatLinksPrompt,
    /// `options.chat.opacity` slider (`0.0..=1.0`).
    ChatOpacity,
    /// `options.accessibility.text_background_opacity` slider — appears on
    /// both the chat and accessibility screens (same `Options` field).
    TextBackgroundOpacity,
    /// `options.chat.scale` slider (`0.0..=1.0`, `0` = off).
    ChatScale,
    /// `options.chat.line_spacing` slider.
    ChatLineSpacing,
    /// `options.chat.delay_instant` slider (`0.0..=6.0` s, `0.1` steps).
    ChatDelay,
    /// `options.chat.width` slider (`0.0..=1.0` → 40..=320 px).
    ChatWidth,
    /// `options.chat.height.focused` slider (`0.0..=1.0` → 20..=180 px).
    ChatHeightFocused,
    /// `options.chat.height.unfocused` slider.
    ChatHeightUnfocused,
    /// `options.narrator` cycle (OFF / All / Chat / System).
    Narrator,
    /// `options.autoSuggestCommands`.
    AutoSuggestCommands,
    /// `options.hideMatchedNames`.
    HideMatchedNames,
    /// `options.reducedDebugInfo`.
    ReducedDebugInfo,
    /// `options.onlyShowSecureChat`.
    OnlyShowSecureChat,
    /// `options.showSubtitles` — aliases `qol.show_subtitles`.
    ShowSubtitles,
    /// `options.accessibility.high_contrast`.
    HighContrast,
    /// `options.autoJump`.
    AutoJump,
    /// `options.accessibility.menu_background_blurriness` — aliases
    /// `video.menu_background_blurriness` (`0..=10`).
    MenuBackgroundBlurriness,
    /// `options.accessibility.text_background` (`backgroundForChatOnly`).
    TextBackgroundOnly,
    /// `options.notifications.display_time` slider (`0.5..=10.0`, `0.1`).
    NotificationDisplayTime,
    /// `options.viewBobbing`.
    ViewBobbing,
    /// `options.toggleCrouch`.
    ToggleCrouch,
    /// `options.toggleSprint`.
    ToggleSprint,
    /// `options.screenEffectScale` slider.
    ScreenEffectScale,
    /// `options.fovEffectScale` slider.
    FovEffectScale,
    /// `options.darknessEffectScale` slider.
    DarknessEffectScale,
    /// `options.damageTiltStrength` slider.
    DamageTiltStrength,
    /// `options.glintSpeed` slider.
    GlintSpeed,
    /// `options.glintStrength` slider.
    GlintStrength,
    /// `options.hideLightningFlashes`.
    HideLightningFlashes,
    /// `options.darkMojangStudiosBackgroundColor`.
    DarkMojangStudiosBackground,
    /// `options.accessibility.panorama_speed` slider.
    PanoramaScrollSpeed,
    /// `options.hideSplashTexts`.
    HideSplashTexts,
    /// `options.accessibility.narrator_hotkey`.
    NarratorHotkey,
    /// `options.forceUnicodeFont`. Vanilla hosts this on the
    /// `LanguageSelectScreen` (`frk`); Megu's Language page is the locale
    /// list, so the row lives with the other glyph/contrast options on
    /// the accessibility grid — one live row, one state field.
    ForceUnicodeFont,
    /// `options.japaneseGlyphVariants`. Same placement note as
    /// [`Self::ForceUnicodeFont`].
    JapaneseGlyphVariants,
    /// `options.telemetry.button` (`telemetryOptInExtra`) on
    /// `TelemetryInfoScreen` (`fsz`).
    TelemetryOptInExtra,
}

/// Slider domain `(min, max, keyboard step)` for [`VanillaOpt`] rows that
/// are `OptionInstance` sliders rather than cycle buttons. `None` means
/// the row is a cycle.
fn slider_domain(opt: VanillaOpt) -> Option<(f64, f64, f64)> {
    Some(match opt {
        VanillaOpt::ChatOpacity
        | VanillaOpt::TextBackgroundOpacity
        | VanillaOpt::ChatScale
        | VanillaOpt::ChatLineSpacing
        | VanillaOpt::ChatWidth
        | VanillaOpt::ChatHeightFocused
        | VanillaOpt::ChatHeightUnfocused
        | VanillaOpt::ScreenEffectScale
        | VanillaOpt::FovEffectScale
        | VanillaOpt::DarknessEffectScale
        | VanillaOpt::DamageTiltStrength
        | VanillaOpt::GlintSpeed
        | VanillaOpt::GlintStrength
        | VanillaOpt::PanoramaScrollSpeed => (0.0, 1.0, 0.01),
        VanillaOpt::ChatDelay => (0.0, 6.0, 0.1),
        VanillaOpt::NotificationDisplayTime => (0.5, 10.0, 0.1),
        _ => return None,
    })
}

impl VanillaOpt {
    /// `true` for `OptionInstance` slider rows (click maps x onto the
    /// track); `false` for `CycleButton` rows.
    pub fn is_slider(self) -> bool {
        slider_domain(self).is_some() || self == VanillaOpt::MenuBackgroundBlurriness
    }

    /// Raw slider value in the option's own domain (`0.0..=6.0` for
    /// `chatDelay`, `0.5..=10.0` for the notification timer, `0..=10`
    /// for menu blur), or `None` on cycle rows.
    fn slider_domain_value(self, s: &UiSettings) -> Option<f64> {
        let v = &s.vanilla;
        Some(match self {
            VanillaOpt::ChatOpacity => v.chat_opacity,
            VanillaOpt::TextBackgroundOpacity => v.text_background_opacity,
            VanillaOpt::ChatScale => v.chat_scale,
            VanillaOpt::ChatLineSpacing => v.chat_line_spacing,
            VanillaOpt::ChatDelay => v.chat_delay,
            VanillaOpt::ChatWidth => v.chat_width,
            VanillaOpt::ChatHeightFocused => v.chat_height_focused,
            VanillaOpt::ChatHeightUnfocused => v.chat_height_unfocused,
            VanillaOpt::ScreenEffectScale => v.screen_effect_scale,
            VanillaOpt::FovEffectScale => v.fov_effect_scale,
            VanillaOpt::DarknessEffectScale => v.darkness_effect_scale,
            VanillaOpt::DamageTiltStrength => v.damage_tilt_strength,
            VanillaOpt::GlintSpeed => v.glint_speed,
            VanillaOpt::GlintStrength => v.glint_strength,
            VanillaOpt::PanoramaScrollSpeed => v.panorama_scroll_speed,
            VanillaOpt::NotificationDisplayTime => v.notifications_display_time,
            VanillaOpt::MenuBackgroundBlurriness => f64::from(s.video.menu_background_blurriness),
            _ => return None,
        })
    }

    /// Current slider fraction `0.0..=1.0` for painting, normalized
    /// against [`slider_domain`]; `None` on cycle rows.
    pub fn slider_frac(self, s: &UiSettings) -> Option<f32> {
        if self == VanillaOpt::MenuBackgroundBlurriness {
            return Some(s.video.menu_background_blurriness as f32 / 10.0);
        }
        let (min, max, _) = slider_domain(self)?;
        let value = self.slider_domain_value(s)?;
        Some(((value - min) / (max - min)).clamp(0.0, 1.0) as f32)
    }

    /// `Label: value` caption, formatted the way the vanilla option's
    /// caption function renders (`options.percent_value`,
    /// `options.pixel_value`, `options.generic_value`, `options.multiplier`).
    pub fn caption(self, s: &UiSettings, lang: UiLang) -> String {
        self.caption_translated(s, lang, None)
    }

    /// Live-translated caption resolving official Vanilla 1.21.1 keys from
    /// `translations` (all 145 `pack.mcmeta` languages) and falling back to
    /// Megu's bilingual `tr(lang, en, ja)` strings when no table is loaded.
    pub fn caption_translated(
        self,
        s: &UiSettings,
        lang: UiLang,
        translations: Option<&HashMap<String, String>>,
    ) -> String {
        let v = &s.vanilla;
        let lookup = |key: &str, en: &'static str, ja: &'static str| -> &str {
            translations
                .and_then(|map| map.get(key))
                .map(String::as_str)
                .unwrap_or_else(|| tr(lang, en, ja))
        };
        let onoff_str = |value: bool| -> String {
            if value {
                lookup("options.on", "ON", "オン").to_owned()
            } else {
                lookup("options.off", "OFF", "オフ").to_owned()
            }
        };
        let generic_fmt = |name: &str, value: &str| -> String {
            let pat = translations
                .and_then(|m| m.get("options.generic_value"))
                .map(String::as_str)
                .unwrap_or("%s: %s");
            format_vanilla_translation(pat, &[name, value])
        };
        let generic = |key: &str, en: &'static str, ja: &'static str, value: String| {
            generic_fmt(lookup(key, en, ja), &value)
        };
        let pct = |key: &str, en: &'static str, ja: &'static str, value: f64| {
            let name = lookup(key, en, ja);
            let num = ((value * 100.0) as i32).to_string();
            let pat = translations
                .and_then(|m| m.get("options.percent_value"))
                .map(String::as_str)
                .unwrap_or("%s: %s%%");
            format_vanilla_translation(pat, &[name, &num])
        };
        let pixels = |key: &str, en: &'static str, ja: &'static str, px: i32| {
            let name = lookup(key, en, ja);
            let num = px.to_string();
            let pat = translations
                .and_then(|m| m.get("options.pixel_value"))
                .map(String::as_str)
                .unwrap_or("%s: %spx");
            format_vanilla_translation(pat, &[name, &num])
        };
        let effect = |key: &str, en: &'static str, ja: &'static str, value: f64| {
            if value == 0.0 {
                generic(key, en, ja, lookup("options.off", "OFF", "オフ").to_owned())
            } else {
                pct(key, en, ja, value)
            }
        };
        match self {
            VanillaOpt::SkinPart(i) => {
                let idx = i.min(6);
                let (en, ja) = MODEL_PART_LABELS[idx];
                let key = format!("options.modelPart.{}", MODEL_PART_ORDER[idx]);
                generic(&key, en, ja, onoff_str(v.model_parts[idx]))
            }
            VanillaOpt::MainHand => generic(
                "options.mainHand",
                "Main Hand",
                "利き手",
                if v.main_hand_right {
                    lookup("options.mainHand.right", "Right", "Right")
                } else {
                    lookup("options.mainHand.left", "Left", "Left")
                }
                .to_owned(),
            ),
            VanillaOpt::RealmsNotifications => generic(
                "options.realmsNotifications",
                "Realms News & Invites",
                "Realmのニュースと招待",
                onoff_str(v.realms_notifications),
            ),
            VanillaOpt::AllowServerListing => generic(
                "options.allowServerListing",
                "Allow Server Listings",
                "サーバーリストの表示を許可",
                onoff_str(v.allow_server_listing),
            ),
            VanillaOpt::ChatVisibility => generic(
                "options.chat.visibility",
                "Chat",
                "チャット",
                match v.chat_visibility.min(2) {
                    CHAT_VISIBILITY_COMMANDS => {
                        lookup("options.chat.visibility.system", "Commands Only", "コマンドのみ")
                    }
                    CHAT_VISIBILITY_HIDDEN => {
                        lookup("options.chat.visibility.hidden", "Hidden", "非表示")
                    }
                    _ => lookup("options.chat.visibility.full", "Shown", "表示"),
                }
                .to_owned(),
            ),
            VanillaOpt::ChatColors => {
                generic("options.chat.color", "Colors", "カラー", onoff_str(v.chat_colors))
            }
            VanillaOpt::ChatLinks => generic(
                "options.chat.links",
                "Web Links",
                "ウェブリンク",
                onoff_str(v.chat_links),
            ),
            VanillaOpt::ChatLinksPrompt => generic(
                "options.chat.links.prompt",
                "Prompt on Links",
                "リンクを確認",
                onoff_str(v.chat_links_prompt),
            ),
            // `chatOpacity` caption shows `(v * 0.9 + 0.1)` as a percent —
            // the slider's usable floor is 10% (`fgs.aG`).
            VanillaOpt::ChatOpacity => pct(
                "options.chat.opacity",
                "Chat Text Opacity",
                "チャットの文字の不透明度",
                v.chat_opacity * 0.9 + 0.1,
            ),
            VanillaOpt::TextBackgroundOpacity => pct(
                "options.accessibility.text_background_opacity",
                "Text Background Opacity",
                "テキストの背景の不透明度",
                v.text_background_opacity,
            ),
            VanillaOpt::ChatScale => {
                if v.chat_scale == 0.0 {
                    generic(
                        "options.chat.scale",
                        "Chat Text Size",
                        "チャットの文字サイズ",
                        lookup("options.off", "OFF", "オフ").to_owned(),
                    )
                } else {
                    pct(
                        "options.chat.scale",
                        "Chat Text Size",
                        "チャットの文字サイズ",
                        v.chat_scale,
                    )
                }
            }
            VanillaOpt::ChatLineSpacing => pct(
                "options.chat.line_spacing",
                "Line Spacing",
                "行間",
                v.chat_line_spacing,
            ),
            VanillaOpt::ChatDelay => {
                if v.chat_delay <= 0.0 {
                    if let Some(t) = translations.and_then(|m| m.get("options.chat.delay_none")) {
                        t.clone()
                    } else {
                        format!(
                            "{}: {}",
                            tr(lang, "Chat Delay", "チャットの遅延"),
                            tr(lang, "None", "なし")
                        )
                    }
                } else {
                    let secs = format!("{:.1}", v.chat_delay);
                    if let Some(pat) = translations.and_then(|m| m.get("options.chat.delay")) {
                        format_vanilla_translation(pat, &[&secs])
                    } else {
                        format!(
                            "{}: {} {}",
                            tr(lang, "Chat Delay", "チャットの遅延"),
                            secs,
                            tr(lang, "seconds", "秒")
                        )
                    }
                }
            }
            VanillaOpt::ChatWidth => pixels("options.chat.width", "Width", "幅", chat_width_px(v.chat_width)),
            VanillaOpt::ChatHeightFocused => pixels(
                "options.chat.height.focused",
                "Focused Height",
                "フォーカス時の高さ",
                chat_height_px(v.chat_height_focused),
            ),
            VanillaOpt::ChatHeightUnfocused => pixels(
                "options.chat.height.unfocused",
                "Unfocused Height",
                "非フォーカス時の高さ",
                chat_height_px(v.chat_height_unfocused),
            ),
            VanillaOpt::Narrator => generic(
                "options.narrator",
                "Narrator",
                "ナレーター",
                match v.narrator.min(3) {
                    NARRATOR_ALL => lookup("options.narrator.all", "Narrates All", "すべてを読み上げ"),
                    NARRATOR_CHAT => lookup("options.narrator.chat", "Narrates Chat", "チャットを読み上げ"),
                    NARRATOR_SYSTEM => {
                        lookup("options.narrator.system", "Narrates System", "システムを読み上げ")
                    }
                    _ => lookup("options.narrator.off", "OFF", "オフ"),
                }
                .to_owned(),
            ),
            VanillaOpt::AutoSuggestCommands => generic(
                "options.autoSuggestCommands",
                "Command Suggestions",
                "コマンド候補",
                onoff_str(v.auto_suggest_commands),
            ),
            VanillaOpt::HideMatchedNames => generic(
                "options.hideMatchedNames",
                "Hide Matched Names",
                "一致した名前を隠す",
                onoff_str(v.hide_matched_names),
            ),
            VanillaOpt::ReducedDebugInfo => generic(
                "options.reducedDebugInfo",
                "Reduced Debug Info",
                "デバッグ情報を簡略化",
                onoff_str(v.reduced_debug_info),
            ),
            VanillaOpt::OnlyShowSecureChat => generic(
                "options.onlyShowSecureChat",
                "Only Show Secure Chat",
                "安全なチャットのみ表示",
                onoff_str(v.only_show_secure_chat),
            ),
            VanillaOpt::ShowSubtitles => generic(
                "options.showSubtitles",
                "Show Subtitles",
                "字幕",
                onoff_str(s.qol.show_subtitles),
            ),
            VanillaOpt::HighContrast => generic(
                "options.accessibility.high_contrast",
                "High Contrast",
                "ハイコントラスト",
                onoff_str(v.high_contrast),
            ),
            VanillaOpt::AutoJump => generic(
                "options.autoJump",
                "Auto-Jump",
                "自動ジャンプ",
                onoff_str(v.auto_jump),
            ),
            VanillaOpt::MenuBackgroundBlurriness => {
                let b = s.video.menu_background_blurriness;
                if b == 0 {
                    generic(
                        "options.accessibility.menu_background_blurriness",
                        "Menu Background Blur",
                        "メニュー背景のぼかし",
                        lookup("options.off", "OFF", "オフ").to_owned(),
                    )
                } else {
                    generic(
                        "options.accessibility.menu_background_blurriness",
                        "Menu Background Blur",
                        "メニュー背景のぼかし",
                        b.to_string(),
                    )
                }
            }
            VanillaOpt::TextBackgroundOnly => generic(
                "options.accessibility.text_background",
                "Text Background",
                "テキストの背景",
                if v.background_for_chat_only {
                    lookup("options.accessibility.text_background.chat", "Chat", "チャット")
                } else {
                    lookup(
                        "options.accessibility.text_background.everywhere",
                        "Everywhere",
                        "すべて",
                    )
                }
                .to_owned(),
            ),
            VanillaOpt::NotificationDisplayTime => {
                let val_num = format!("{:.1}", v.notifications_display_time);
                let mult_pat = translations
                    .and_then(|m| m.get("options.multiplier"))
                    .map(String::as_str)
                    .unwrap_or("%sx");
                let mult_str = format_vanilla_translation(mult_pat, &[&val_num]);
                generic(
                    "options.notifications.display_time",
                    "Notification Time",
                    "通知時間",
                    mult_str,
                )
            }
            VanillaOpt::ViewBobbing => generic(
                "options.viewBobbing",
                "View Bobbing",
                "視点の揺れ",
                onoff_str(v.view_bobbing),
            ),
            VanillaOpt::ToggleCrouch => {
                let val = if translations.is_some() {
                    if v.toggle_crouch {
                        lookup("options.key.toggle", "Toggle", "切り替え").to_owned()
                    } else {
                        lookup("options.key.hold", "Hold", "長押し").to_owned()
                    }
                } else {
                    onoff(lang, v.toggle_crouch)
                };
                generic("key.sneak", "Sneak", "スニーク", val)
            }
            VanillaOpt::ToggleSprint => {
                let val = if translations.is_some() {
                    if v.toggle_sprint {
                        lookup("options.key.toggle", "Toggle", "切り替え").to_owned()
                    } else {
                        lookup("options.key.hold", "Hold", "長押し").to_owned()
                    }
                } else {
                    onoff(lang, v.toggle_sprint)
                };
                generic("key.sprint", "Sprint", "スプリント", val)
            }
            VanillaOpt::ScreenEffectScale => effect(
                "options.screenEffectScale",
                "Distortion Effects",
                "画面効果",
                v.screen_effect_scale,
            ),
            VanillaOpt::FovEffectScale => effect(
                "options.fovEffectScale",
                "FOV Effects",
                "FOV効果",
                v.fov_effect_scale,
            ),
            VanillaOpt::DarknessEffectScale => effect(
                "options.darknessEffectScale",
                "Darkness Pulsing",
                "暗闇の明滅",
                v.darkness_effect_scale,
            ),
            VanillaOpt::DamageTiltStrength => effect(
                "options.damageTiltStrength",
                "Damage Tilt",
                "ダメージの揺れ",
                v.damage_tilt_strength,
            ),
            VanillaOpt::GlintSpeed => effect(
                "options.glintSpeed",
                "Glint Speed",
                "光沢の速度",
                v.glint_speed,
            ),
            VanillaOpt::GlintStrength => effect(
                "options.glintStrength",
                "Glint Strength",
                "光沢の強さ",
                v.glint_strength,
            ),
            VanillaOpt::HideLightningFlashes => generic(
                "options.hideLightningFlashes",
                "Hide Lightning Flashes",
                "雷の閃光を隠す",
                onoff_str(v.hide_lightning_flashes),
            ),
            VanillaOpt::DarkMojangStudiosBackground => generic(
                "options.darkMojangStudiosBackgroundColor",
                "Monochrome Logo",
                "モノクロロゴ",
                onoff_str(v.dark_mojang_studios_background),
            ),
            VanillaOpt::PanoramaScrollSpeed => pct(
                "options.accessibility.panorama_speed",
                "Panorama Scroll Speed",
                "パノラマのスクロール速度",
                v.panorama_scroll_speed,
            ),
            VanillaOpt::HideSplashTexts => generic(
                "options.hideSplashTexts",
                "Hide Splash Texts",
                "スプラッシュテキストを隠す",
                onoff_str(v.hide_splash_texts),
            ),
            VanillaOpt::NarratorHotkey => generic(
                "options.accessibility.narrator_hotkey",
                "Narrator Hotkey",
                "ナレーターホットキー",
                onoff_str(v.narrator_hotkey),
            ),
            VanillaOpt::ForceUnicodeFont => generic(
                "options.forceUnicodeFont",
                "Force Unicode Font",
                "Unicodeフォントを強制",
                onoff_str(v.force_unicode_font),
            ),
            VanillaOpt::JapaneseGlyphVariants => generic(
                "options.japaneseGlyphVariants",
                "Japanese Glyph Variants",
                "日本語の字形",
                onoff_str(v.japanese_glyph_variants),
            ),
            VanillaOpt::TelemetryOptInExtra => generic(
                "telemetry_info.opt_in.description",
                "Optional Telemetry",
                "追加テレメトリー",
                onoff_str(v.telemetry_opt_in_extra),
            ),
        }
    }

    /// Click activation: sliders take the x-fraction of the row rect;
    /// cycles advance one step (vanilla `CycleButton` semantics).
    /// Returns `true` when the settings actually changed.
    pub fn apply_activation(self, s: &mut UiSettings, frac: Option<f32>) -> bool {
        if let Some(frac) = frac {
            return self.set_slider_frac(s, frac);
        }
        self.cycle(s, 1)
    }

    /// Left/Right keyboard adjust: `dir` is `-1` or `+1`.
    pub fn adjust(self, s: &mut UiSettings, dir: i32) -> bool {
        if self.is_slider() && self != VanillaOpt::MenuBackgroundBlurriness {
            let Some((min, max, step)) = slider_domain(self) else {
                return false;
            };
            let cur = self.slider_domain_value(s).unwrap_or(min);
            let next = (cur + f64::from(dir) * step).clamp(min, max);
            return self.set_slider_value(s, next);
        }
        self.cycle(s, dir)
    }

    fn set_slider_frac(self, s: &mut UiSettings, frac: f32) -> bool {
        if self == VanillaOpt::MenuBackgroundBlurriness {
            let next = (frac * 10.0).round().clamp(0.0, 10.0) as u32;
            if s.video.menu_background_blurriness == next {
                return false;
            }
            s.video.menu_background_blurriness = next;
            return true;
        }
        let Some((min, max, _)) = slider_domain(self) else {
            return false;
        };
        self.set_slider_value(s, min + f64::from(frac.clamp(0.0, 1.0)) * (max - min))
    }

    fn set_slider_value(self, s: &mut UiSettings, value: f64) -> bool {
        let v = &mut s.vanilla;
        let slot = match self {
            VanillaOpt::ChatOpacity => &mut v.chat_opacity,
            VanillaOpt::TextBackgroundOpacity => &mut v.text_background_opacity,
            VanillaOpt::ChatScale => &mut v.chat_scale,
            VanillaOpt::ChatLineSpacing => &mut v.chat_line_spacing,
            VanillaOpt::ChatDelay => &mut v.chat_delay,
            VanillaOpt::ChatWidth => &mut v.chat_width,
            VanillaOpt::ChatHeightFocused => &mut v.chat_height_focused,
            VanillaOpt::ChatHeightUnfocused => &mut v.chat_height_unfocused,
            VanillaOpt::ScreenEffectScale => &mut v.screen_effect_scale,
            VanillaOpt::FovEffectScale => &mut v.fov_effect_scale,
            VanillaOpt::DarknessEffectScale => &mut v.darkness_effect_scale,
            VanillaOpt::DamageTiltStrength => &mut v.damage_tilt_strength,
            VanillaOpt::GlintSpeed => &mut v.glint_speed,
            VanillaOpt::GlintStrength => &mut v.glint_strength,
            VanillaOpt::PanoramaScrollSpeed => &mut v.panorama_scroll_speed,
            VanillaOpt::NotificationDisplayTime => &mut v.notifications_display_time,
            _ => return false,
        };
        let Some((min, max, _)) = slider_domain(self) else {
            return false;
        };
        // `chatDelay`/`notificationDisplayTime` ride `0.1` stops
        // (`fgr.f` int range mapped `/10`); the rest are continuous.
        let quantized = if matches!(
            self,
            VanillaOpt::ChatDelay | VanillaOpt::NotificationDisplayTime
        ) {
            (value * 10.0).round() / 10.0
        } else {
            value
        };
        let next = quantized.clamp(min, max);
        if *slot == next {
            return false;
        }
        *slot = next;
        true
    }

    /// Cycle one step (`dir` `-1`/`+1`, wrapping like vanilla's
    /// `CycleButton`).
    fn cycle(self, s: &mut UiSettings, dir: i32) -> bool {
        let v = &mut s.vanilla;
        match self {
            VanillaOpt::SkinPart(i) => {
                let i = i.min(6);
                v.model_parts[i] = !v.model_parts[i];
                true
            }
            VanillaOpt::MainHand => {
                v.main_hand_right = !v.main_hand_right;
                true
            }
            VanillaOpt::RealmsNotifications => flip(&mut v.realms_notifications),
            VanillaOpt::AllowServerListing => flip(&mut v.allow_server_listing),
            VanillaOpt::ChatVisibility => {
                v.chat_visibility = ((v.chat_visibility as i32 + dir).rem_euclid(3)) as u8;
                true
            }
            VanillaOpt::ChatColors => flip(&mut v.chat_colors),
            VanillaOpt::ChatLinks => flip(&mut v.chat_links),
            VanillaOpt::ChatLinksPrompt => flip(&mut v.chat_links_prompt),
            VanillaOpt::Narrator => {
                v.narrator = ((v.narrator as i32 + dir).rem_euclid(4)) as u8;
                true
            }
            VanillaOpt::AutoSuggestCommands => flip(&mut v.auto_suggest_commands),
            VanillaOpt::HideMatchedNames => flip(&mut v.hide_matched_names),
            VanillaOpt::ReducedDebugInfo => flip(&mut v.reduced_debug_info),
            VanillaOpt::OnlyShowSecureChat => flip(&mut v.only_show_secure_chat),
            VanillaOpt::ShowSubtitles => {
                s.qol.show_subtitles = !s.qol.show_subtitles;
                true
            }
            VanillaOpt::HighContrast => flip(&mut v.high_contrast),
            VanillaOpt::AutoJump => flip(&mut v.auto_jump),
            VanillaOpt::MenuBackgroundBlurriness => {
                let next = (s.video.menu_background_blurriness as i32 + dir).rem_euclid(11);
                s.video.menu_background_blurriness = next as u32;
                true
            }
            VanillaOpt::TextBackgroundOnly => flip(&mut v.background_for_chat_only),
            VanillaOpt::ViewBobbing => flip(&mut v.view_bobbing),
            VanillaOpt::ToggleCrouch => flip(&mut v.toggle_crouch),
            VanillaOpt::ToggleSprint => flip(&mut v.toggle_sprint),
            VanillaOpt::HideLightningFlashes => flip(&mut v.hide_lightning_flashes),
            VanillaOpt::DarkMojangStudiosBackground => flip(&mut v.dark_mojang_studios_background),
            VanillaOpt::HideSplashTexts => flip(&mut v.hide_splash_texts),
            VanillaOpt::NarratorHotkey => flip(&mut v.narrator_hotkey),
            VanillaOpt::ForceUnicodeFont => flip(&mut v.force_unicode_font),
            VanillaOpt::JapaneseGlyphVariants => flip(&mut v.japanese_glyph_variants),
            VanillaOpt::TelemetryOptInExtra => flip(&mut v.telemetry_opt_in_extra),
            _ => false,
        }
    }
}

/// `options.modelPart.*` labels in [`MODEL_PART_ORDER`] — English plus a
/// compact Japanese gloss for Megu's bilingual `tr` path.
const MODEL_PART_LABELS: [(&str, &str); 7] = [
    ("Cape", "マント"),
    ("Jacket", "ジャケット"),
    ("Left Sleeve", "左袖"),
    ("Right Sleeve", "右袖"),
    ("Left Pant Leg", "左ズボン"),
    ("Right Pant Leg", "右ズボン"),
    ("Hat", "帽子"),
];

fn flip(v: &mut bool) -> bool {
    *v = !*v;
    true
}

/// `ON`/`OFF` cycle value (`options.on`/`options.off`).
fn onoff(lang: UiLang, value: bool) -> String {
    if value {
        tr(lang, "ON", "オン").to_string()
    } else {
        tr(lang, "OFF", "オフ").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_vanilla_options() {
        let o = VanillaOptions::default();
        assert!(o.model_parts.iter().all(|p| *p));
        assert!(o.main_hand_right);
        assert!(o.realms_notifications);
        assert!(o.allow_server_listing);
        assert_eq!(o.chat_visibility, CHAT_VISIBILITY_SHOWN);
        assert_eq!(o.chat_opacity, 1.0);
        assert_eq!(o.text_background_opacity, 0.5);
        assert_eq!(o.chat_height_unfocused, CHAT_HEIGHT_UNFOCUSED_DEFAULT);
        assert_eq!(o.narrator, NARRATOR_OFF);
        assert!(o.background_for_chat_only);
        assert_eq!(o.notifications_display_time, 1.0);
        assert!(o.view_bobbing);
        assert_eq!(o.glint_speed, 0.5);
        assert_eq!(o.glint_strength, 0.75);
        assert!(o.narrator_hotkey);
        assert!(!o.telemetry_opt_in_extra);
    }

    #[test]
    fn skin_parts_bitmask_follows_cmy_order() {
        let mut o = VanillaOptions::default();
        // Only cape (bit0) and hat (bit6): 0b0100_0001 = 0x41.
        o.model_parts.fill(false);
        o.model_parts[0] = true;
        o.model_parts[6] = true;
        assert_eq!(o.skin_parts_bitmask(), 0x41);
        assert_eq!(o.client_information("en_us").skin_parts, 0x41);
    }

    #[test]
    fn client_information_maps_chat_and_hand() {
        let o = VanillaOptions {
            chat_visibility: CHAT_VISIBILITY_HIDDEN,
            chat_colors: false,
            main_hand_right: false,
            allow_server_listing: false,
            ..VanillaOptions::default()
        };
        let info = o.client_information("ja_jp");
        assert_eq!(info.language, "ja_jp");
        assert_eq!(info.chat_visibility, 2);
        assert!(!info.chat_colors);
        assert_eq!(info.main_hand, 0);
        assert!(!info.allow_server_listings);
        assert!(!info.enable_text_filtering);
    }

    #[test]
    fn options_txt_round_trip_is_stable() {
        let o = VanillaOptions::default();
        let lines = o.options_txt_lines();
        let mut text = String::from("version:3465\nfoo:bar\n");
        for (k, v) in &lines {
            text.push_str(&format!("{k}:{v}\n"));
        }
        let merged = o.merge_options_txt(&text);
        let mut reparsed = VanillaOptions::default();
        assert!(reparsed.apply_options_txt(&merged));
        assert_eq!(reparsed, o);
        // Idempotent: merging again changes nothing.
        assert_eq!(o.merge_options_txt(&merged), merged);
    }

    #[test]
    fn options_txt_parses_vanilla_file_shapes() {
        let mut o = VanillaOptions::default();
        // Real vanilla shapes: JSON-quoted mainHand, `0:enabled`-style
        // leftovers, plain bools/doubles.
        let text = "chatVisibility:2:hidden\nmainHand:\"left\"\nchatOpacity:0.5\n\
                    modelPart_cape:false\nmodelPart_hat:false\nnarrator:3\n\
                    chatDelay:1.5\nnotificationDisplayTime:2.5\nbobView:false\n";
        assert!(o.apply_options_txt(text));
        assert_eq!(o.chat_visibility, CHAT_VISIBILITY_HIDDEN);
        assert!(!o.main_hand_right);
        assert_eq!(o.chat_opacity, 0.5);
        assert!(!o.model_parts[0]);
        assert!(!o.model_parts[6]);
        assert_eq!(o.narrator, NARRATOR_SYSTEM);
        assert_eq!(o.chat_delay, 1.5);
        assert_eq!(o.notifications_display_time, 2.5);
        assert!(!o.view_bobbing);
    }

    #[test]
    fn merge_preserves_foreign_lines_and_drops_duplicates() {
        let o = VanillaOptions::default();
        let existing =
            "version:3465\nresourcePacks:[]\nchatOpacity:0.25\nchatOpacity:0.5\nlang:ja_jp\n";
        let merged = o.merge_options_txt(existing);
        assert!(merged.contains("version:3465"));
        assert!(merged.contains("resourcePacks:[]"));
        assert!(merged.contains("lang:ja_jp"));
        assert!(merged.contains("chatOpacity:1.0"));
        assert!(!merged.contains("chatOpacity:0.25"));
        assert_eq!(merged.matches("chatOpacity:").count(), 1);
    }

    #[test]
    fn chat_pixel_metrics_match_fin() {
        assert_eq!(chat_width_px(1.0), 320);
        assert_eq!(chat_width_px(0.0), 40);
        assert_eq!(chat_height_px(1.0), 180);
        assert_eq!(chat_height_px(0.0), 20);
    }
}

#[cfg(test)]
mod vanilla_option_round_trip_tests {
    use super::*;

    #[test]
    fn promoted_option_defaults_match_the_vanilla_options_constructor() {
        let o = VanillaOptions::default();
        // `fgs.<init>` bytecode evidence for each default.
        assert_eq!(o.attack_indicator, ATTACK_INDICATOR_CROSSHAIR);
        assert_eq!(o.graphics_mode, GRAPHICS_MODE_FANCY);
        assert_eq!(o.particles, PARTICLES_ALL);
        assert_eq!(o.simulation_distance, 12);
        assert_eq!(o.entity_distance_scaling, 1.0);
        assert_eq!(o.mipmap_levels, 4);
        assert_eq!(o.biome_blend_radius, 2);
        assert_eq!(o.prioritize_chunk_updates, PRIORITIZE_CHUNK_UPDATES_NONE);
        assert!(o.show_autosave_indicator);
        assert!(!o.operator_items_tab);
        assert!(o.raw_mouse_input);
        assert_eq!(o.mouse_wheel_sensitivity, 1.0);
        assert!(!o.discrete_mouse_scroll);
        assert!(!o.force_unicode_font);
        assert!(!o.directional_audio);
        // `Options.aG()` seeds this from the OS locale, so the value is
        // whatever the build host reports — never a hardcoded literal.
        assert_eq!(o.japanese_glyph_variants, default_japanese_glyph_variants());
    }

    #[test]
    fn every_promoted_option_round_trips_through_options_txt() {
        let written = VanillaOptions {
            attack_indicator: ATTACK_INDICATOR_HOTBAR,
            graphics_mode: GRAPHICS_MODE_FABULOUS,
            particles: PARTICLES_MINIMAL,
            simulation_distance: 20,
            entity_distance_scaling: 2.5,
            mipmap_levels: 0,
            biome_blend_radius: 7,
            prioritize_chunk_updates: PRIORITIZE_CHUNK_UPDATES_NEARBY,
            show_autosave_indicator: false,
            operator_items_tab: true,
            raw_mouse_input: false,
            mouse_wheel_sensitivity: 1.5,
            discrete_mouse_scroll: true,
            force_unicode_font: true,
            japanese_glyph_variants: !default_japanese_glyph_variants(),
            directional_audio: true,
            ..VanillaOptions::default()
        };

        let text: String = written
            .options_txt_lines()
            .into_iter()
            .map(|(k, v)| format!("{k}:{v}\n"))
            .collect();
        let mut read = VanillaOptions::default();
        assert!(read.apply_options_txt(&text));
        assert_eq!(read, written);
    }

    #[test]
    fn glyph_switches_are_addressable_options_txt_keys() {
        // Vanilla's own key spellings — a hand-edited options.txt must
        // reach the same fields the UI rows drive.
        let mut o = VanillaOptions::default();
        assert!(o.apply_options_txt("forceUnicodeFont:true"));
        assert!(o.force_unicode_font);
        let mut o = VanillaOptions::default();
        assert!(o.apply_options_txt("japaneseGlyphVariants:true"));
        assert!(o.japanese_glyph_variants);
        let mut o = VanillaOptions::default();
        assert!(o.apply_options_txt("attackIndicator:2"));
        assert_eq!(o.attack_indicator, ATTACK_INDICATOR_HOTBAR);
        // Out-of-range ids clamp instead of producing an unreachable mode.
        let mut o = VanillaOptions::default();
        assert!(o.apply_options_txt("attackIndicator:9"));
        assert_eq!(o.attack_indicator, ATTACK_INDICATOR_HOTBAR);
    }

    /// `options.graphicsMode` is a bare enum id in `options.txt` exactly
    /// like `attackIndicator`: every stop round-trips verbatim, and an
    /// out-of-range id clamps to `Fabulous!` rather than inventing a mode.
    #[test]
    fn graphics_mode_round_trips_every_stop_through_options_txt() {
        for mode in [GRAPHICS_MODE_FAST, GRAPHICS_MODE_FANCY, GRAPHICS_MODE_FABULOUS] {
            let written = VanillaOptions {
                graphics_mode: mode,
                ..VanillaOptions::default()
            };
            let text: String = written
                .options_txt_lines()
                .into_iter()
                .map(|(k, v)| format!("{k}:{v}\n"))
                .collect();
            assert!(
                text.contains(&format!("graphicsMode:{mode}\n")),
                "graphicsMode missing from the saved lines: {text}"
            );
            let mut read = VanillaOptions::default();
            assert!(read.apply_options_txt(&text));
            assert_eq!(read.graphics_mode, mode);
        }

        let mut clamped = VanillaOptions::default();
        assert!(clamped.apply_options_txt("graphicsMode:7"));
        assert_eq!(clamped.graphics_mode, GRAPHICS_MODE_FABULOUS);
    }
}
