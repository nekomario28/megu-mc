// SPDX-License-Identifier: LGPL-3.0-or-later
//! Quality-of-life, fair-play, and crash-report settings.

use super::hud::CompactDebugHudConfig;
use super::language::UiLang;

/// When (and whether) a crash report may leave the machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrashReportMode {
    /// Always ask first (the default; the recovery screen gates on it).
    #[default]
    Ask,
    /// Send automatically, but only for hard crashes.
    AutoCrashOnly,
    /// Never send.
    Off,
}

impl CrashReportMode {
    pub fn next(self) -> Self {
        match self {
            Self::Ask => Self::AutoCrashOnly,
            Self::AutoCrashOnly => Self::Off,
            Self::Off => Self::Ask,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Ask, UiLang::En) => "Ask",
            (Self::AutoCrashOnly, UiLang::En) => "Auto (crashes only)",
            (Self::Off, UiLang::En) => "Off",
            (Self::Ask, UiLang::Ja) => "確認",
            (Self::AutoCrashOnly, UiLang::Ja) => "クラッシュ時のみ",
            (Self::Off, UiLang::Ja) => "オフ",
        }
    }
}

/// Quality-of-life settings page state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QolSettings {
    /// Smooth scroll-zoom on a held key. `false` by default: vanilla 1.21.1
    /// has no zoom key at all, so even the eased version is an opt-in.
    pub smooth_zoom: bool,
    /// Warn when tool durability drops below this percent (`0..=100`).
    /// `0` (off) by default — vanilla paints no durability overlay.
    pub tool_warn_percent: u8,
    /// Opt-in guard blocking the swing that would break a tool.
    pub prevent_tool_break: bool,
    /// Chat ring capacity `100..=5000` lines.
    pub chat_history_lines: usize,
    /// Keep chat history across disconnects/reconnects.
    pub retain_chat_on_reconnect: bool,
    pub crash_report_mode: CrashReportMode,
    /// Whether the Support button is clickable from the Title screen.
    ///
    /// Vanilla 1.21.1 renders no support/contribute links on its title
    /// screen at all, so this flag cannot add any: it only gates the
    /// click-through of a button the About/Pause surface paints, and the
    /// project's own links live there. `UiState::link_action` reads it for
    /// the title-gated variant.
    pub show_support_links: bool,
    /// Opt-in Compact Debug HUD overlay; `enabled` stays `false` by default so the
    /// vanilla-style HUD is untouched until the player turns it on.
    pub compact_debug_hud: CompactDebugHudConfig,
    /// Directional accessibility subtitles — opt-in (`false` by default).
    pub show_subtitles: bool,
    /// Opt-in auto-reconnect on unexpected drops
    /// ([`crate::qol_helpers::AutoReconnectController`]) — `false` by
    /// default so public servers never see an unattended redial.
    pub auto_reconnect: bool,
    /// Opt-in hotbar refill from the inventory on stack depletion —
    /// `false` by default (opinionated gameplay helper).
    pub auto_replenish: bool,
    /// Opt-in quick-stack-to-nearby-chests helper — `false` by
    /// default (opinionated gameplay helper).
    pub quick_stack_nearby: bool,
    /// Opt-in hunger/saturation preview on food tooltips — `false` by
    /// default (yields to a dedicated food-stats mod install).
    pub food_saturation_preview: bool,
    /// Shulker Box / Bundle contents inside the item tooltip — `false`
    /// by default (yields to dedicated shulker-tooltip mods; kept only
    /// for settings-file backward compatibility and programmatic
    /// toggles — the QoL settings tab no longer surfaces it).
    pub shulker_tooltip_peek: bool,
    /// Chat scroll-lock: reading older chat is never yanked to the
    /// bottom by new messages. `false` by default — vanilla always pins
    /// the newest line, so the lock is an explicit opt-in.
    pub chat_scroll_lock: bool,
    /// Top-right toast stack. `false` by default: vanilla 1.21.1 has no
    /// toast surface outside its own advancement/recipe toasts.
    pub toast_notifications: bool,
    /// Recipe browser side panels beside open container
    /// screens — `false` by default (opt-in; `Ctrl+O` toggles it
    /// in-game too).
    pub recipe_overlay_enabled: bool,
    /// See-through Seamless Portals dimension gates — built-in module #6
    /// in the Mods screen. `false` by default: vanilla 1.21.1 hard-cuts at
    /// a portal, so the see-through gate passes stay off until a player
    /// asks for them.
    pub seamless_portals: bool,
    /// Player names the client hides, feeding vanilla
    /// `options.hideMatchedNames` (`ChatListener.handleSystemMessage`).
    /// Empty until the Social Interactions screen exists (audited P2 gap);
    /// `hide_matched_names` is a no-op while it stays empty, exactly like
    /// vanilla with no hidden players.
    pub blocked_chat_senders: std::collections::BTreeSet<String>,
}

impl Default for QolSettings {
    fn default() -> Self {
        Self {
            smooth_zoom: false,
            tool_warn_percent: 0,
            prevent_tool_break: false,
            // Vanilla defaults: 100-line chat ring, no cross-reconnect
            // retention, no Support/Contribute chrome.
            chat_history_lines: 100,
            retain_chat_on_reconnect: false,
            crash_report_mode: CrashReportMode::Ask,
            show_support_links: false,
            compact_debug_hud: CompactDebugHudConfig::default(),
            show_subtitles: false,
            // Every seamless helper is strictly opt-in. The mod-overlapping
            // four (replenish / quick-stack / food preview / shulker peek)
            // yield to the dedicated community mods; chat scroll-lock and
            // toasts are Megu inventions vanilla never had, so they start
            // off too and only a player who turned them on ever sees them.
            auto_reconnect: false,
            auto_replenish: false,
            quick_stack_nearby: false,
            food_saturation_preview: false,
            shulker_tooltip_peek: false,
            chat_scroll_lock: false,
            toast_notifications: false,
            recipe_overlay_enabled: false,
            // Vanilla 1.21.1 hard-cuts at a portal; the see-through gates
            // are an explicit opt-in built-in module.
            seamless_portals: false,
            blocked_chat_senders: std::collections::BTreeSet::new(),
        }
    }
}

/// Coarse Compact Debug HUD preset the QoL toggle cycles through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompactDebugHudPreset {
    /// Overlay hidden (default).
    #[default]
    Off,
    /// Basic segments only: fps, coords, facing, biome, ping.
    Basic,
    /// Basic plus every Advanced segment (1% low, MSPT/TPS, RAM, CPU,
    /// GPU, VRAM, chunks/entities, light, shader/audio).
    Advanced,
}

impl QolSettings {
    /// The preset the QoL Compact Debug HUD toggle reports: `Off` while
    /// `compact_debug_hud.enabled` is `false`, `Advanced` when every advanced
    /// segment is on, `Basic` otherwise.
    pub fn compact_debug_hud_preset(&self) -> CompactDebugHudPreset {
        if !self.compact_debug_hud.enabled {
            CompactDebugHudPreset::Off
        } else if self.compact_debug_hud_is_advanced() {
            CompactDebugHudPreset::Advanced
        } else {
            CompactDebugHudPreset::Basic
        }
    }

    pub(super) fn compact_debug_hud_is_advanced(&self) -> bool {
        let m = &self.compact_debug_hud;
        m.show_one_percent_low
            && m.show_mspt_tps
            && m.show_ram
            && m.show_cpu
            && m.show_gpu
            && m.show_vram
            && m.show_chunks_entities
            && m.show_light_level
            && m.show_shader_audio_status
    }

    /// Cycle the Compact Debug HUD Off → Basic → Advanced → Off, preserving the
    /// configured anchor and the player's individual segment choices
    /// while the overlay stays enabled.
    pub fn cycle_compact_debug_hud(&mut self) {
        match self.compact_debug_hud_preset() {
            CompactDebugHudPreset::Off => {
                self.compact_debug_hud = CompactDebugHudConfig {
                    enabled: true,
                    anchor: self.compact_debug_hud.anchor,
                    ..CompactDebugHudConfig::default()
                };
            }
            CompactDebugHudPreset::Basic => {
                let m = &mut self.compact_debug_hud;
                m.show_one_percent_low = true;
                m.show_mspt_tps = true;
                m.show_ram = true;
                m.show_cpu = true;
                m.show_gpu = true;
                m.show_vram = true;
                m.show_chunks_entities = true;
                m.show_light_level = true;
                m.show_shader_audio_status = true;
            }
            CompactDebugHudPreset::Advanced => {
                self.compact_debug_hud.enabled = false;
            }
        }
    }
}

/// How much map-mod feature surface a hosted world permits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinimapMode {
    /// Map mods run with every feature enabled (default).
    #[default]
    Unrestricted,
    /// Maps run gated by the `allow_*` switches.
    FairPlay,
    /// No minimap/world-map features at all.
    Disabled,
}

impl MinimapMode {
    pub fn next(self) -> Self {
        match self {
            Self::Unrestricted => Self::FairPlay,
            Self::FairPlay => Self::Disabled,
            Self::Disabled => Self::Unrestricted,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Unrestricted, UiLang::En) => "Unrestricted",
            (Self::FairPlay, UiLang::En) => "Fair-Play",
            (Self::Disabled, UiLang::En) => "Disabled",
            (Self::Unrestricted, UiLang::Ja) => "無制限",
            (Self::FairPlay, UiLang::Ja) => "フェアプレイ",
            (Self::Disabled, UiLang::Ja) => "無効",
        }
    }
}

/// Who may appear on a player's radar in a hosted world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayerRadarScope {
    /// Every player (default).
    #[default]
    All,
    /// Self, operators, and party members only.
    PartyOnly,
    /// Self and operators only.
    None,
}

impl PlayerRadarScope {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::PartyOnly,
            Self::PartyOnly => Self::None,
            Self::None => Self::All,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::All, UiLang::En) => "All",
            (Self::PartyOnly, UiLang::En) => "Party Only",
            (Self::None, UiLang::En) => "None",
            (Self::All, UiLang::Ja) => "すべて",
            (Self::PartyOnly, UiLang::Ja) => "パーティーのみ",
            (Self::None, UiLang::Ja) => "なし",
        }
    }
}

/// Host fair-play switches applied to worlds this client hosts
/// (integrated server, LAN share, friend relay). All-opt-in: defaults
/// permit everything, matching the server's `OPS-4` keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FairPlaySettings {
    pub minimap_mode: MinimapMode,
    pub allow_cave_map: bool,
    pub allow_mob_radar: bool,
    pub player_radar_scope: PlayerRadarScope,
    pub allow_waypoint_teleport: bool,
    /// Per-world `[anticheat]` toggles for worlds this client hosts —
    /// session state mirrored into the world's `server.toml`, never
    /// persisted into the global client settings.
    pub host_anti_xray: bool,
    pub host_hide_underground: bool,
    pub host_anti_fullbright: bool,
}

impl Default for FairPlaySettings {
    fn default() -> Self {
        Self {
            minimap_mode: MinimapMode::Unrestricted,
            allow_cave_map: true,
            allow_mob_radar: true,
            player_radar_scope: PlayerRadarScope::All,
            allow_waypoint_teleport: true,
            host_anti_xray: false,
            host_hide_underground: false,
            host_anti_fullbright: false,
        }
    }
}
