// SPDX-License-Identifier: LGPL-3.0-or-later
//! Audio buses and per-category volume settings.

use super::language::{tr, UiLang};
use super::settings_session::SettingKey;
use super::widget::WidgetId;

/// Vanilla `SoundSource` (`avq`) — the ten per-category volume buses the
/// `SoundOptionsScreen` sliders and `SetVolumes` gain table are indexed by.
///
/// Named `SoundBus` rather than `SoundSource` because
/// `megu_client::spatial_audio::SoundSource` is the 3D *emitter* record;
/// the discriminants here are the wire ids `avq.ordinal()` produces, which
/// is exactly the index `megu_client::audio_out` already uses for its
/// `categories: [f32; 10]` gain table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundBus {
    /// `avq.a` — the master bus (also `AudioSettings::master`).
    Master,
    /// `avq.b` — `soundCategory.music`.
    Music,
    /// `avq.c` — `soundCategory.record` (jukebox/note blocks).
    Record,
    /// `avq.d` — `soundCategory.weather`.
    Weather,
    /// `avq.e` — `soundCategory.block`.
    Blocks,
    /// `avq.f` — `soundCategory.hostile`.
    Hostile,
    /// `avq.g` — `soundCategory.neutral`.
    Neutral,
    /// `avq.h` — `soundCategory.player`.
    Players,
    /// `avq.i` — `soundCategory.ambient`.
    Ambient,
    /// `avq.j` — `soundCategory.voice`.
    Voice,
}

impl SoundBus {
    /// All ten buses in `avq` declaration order.
    pub const ALL: [Self; 10] = [
        Self::Master,
        Self::Music,
        Self::Record,
        Self::Weather,
        Self::Blocks,
        Self::Hostile,
        Self::Neutral,
        Self::Players,
        Self::Ambient,
        Self::Voice,
    ];

    /// The `avq` ordinal — the index into the mixer's `categories` table.
    pub const fn id(self) -> usize {
        match self {
            Self::Master => 0,
            Self::Music => 1,
            Self::Record => 2,
            Self::Weather => 3,
            Self::Blocks => 4,
            Self::Hostile => 5,
            Self::Neutral => 6,
            Self::Players => 7,
            Self::Ambient => 8,
            Self::Voice => 9,
        }
    }

    /// The `soundCategory.*` translation key this bus' slider row is
    /// captioned with — the key `I18nCatalog` is queried for before the
    /// [`Self::label`] fallback pair.
    pub const fn caption_key(self) -> &'static str {
        match self {
            Self::Master => "soundCategory.master",
            Self::Music => "soundCategory.music",
            Self::Record => "soundCategory.record",
            Self::Weather => "soundCategory.weather",
            Self::Blocks => "soundCategory.block",
            Self::Hostile => "soundCategory.hostile",
            Self::Neutral => "soundCategory.neutral",
            Self::Players => "soundCategory.player",
            Self::Ambient => "soundCategory.ambient",
            Self::Voice => "soundCategory.voice",
        }
    }

    /// The widget id this bus' volume slider is painted as.
    pub const fn widget_id(self) -> WidgetId {
        match self {
            Self::Master => WidgetId::AudioMaster,
            Self::Music => WidgetId::AudioMusic,
            Self::Record => WidgetId::AudioRecord,
            Self::Weather => WidgetId::AudioWeather,
            Self::Blocks => WidgetId::AudioBlocks,
            Self::Hostile => WidgetId::AudioHostile,
            Self::Neutral => WidgetId::AudioFriendly,
            Self::Players => WidgetId::AudioPlayers,
            Self::Ambient => WidgetId::AudioAmbient,
            Self::Voice => WidgetId::AudioVoice,
        }
    }

    /// The setting this bus' slider reverts and dirties against.
    pub const fn setting_key(self) -> SettingKey {
        match self {
            Self::Master => SettingKey::AudioMaster,
            Self::Music => SettingKey::AudioMusic,
            Self::Record => SettingKey::AudioRecord,
            Self::Weather => SettingKey::AudioWeather,
            Self::Blocks => SettingKey::AudioBlocks,
            Self::Hostile => SettingKey::AudioHostile,
            Self::Neutral => SettingKey::AudioFriendly,
            Self::Players => SettingKey::AudioPlayers,
            Self::Ambient => SettingKey::AudioAmbient,
            Self::Voice => SettingKey::AudioVoice,
        }
    }

    /// `soundCategory.*` caption (`options.generic_value` of the slider).
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Master => tr(lang, "Master Volume", "マスター音量"),
            Self::Music => tr(lang, "Music", "音楽"),
            Self::Record => tr(lang, "Jukebox/Note Blocks", "音符ブロック"),
            Self::Weather => tr(lang, "Weather", "天候"),
            Self::Blocks => tr(lang, "Blocks", "ブロック"),
            Self::Hostile => tr(lang, "Hostile Creatures", "敵対クリーチャー"),
            Self::Neutral => tr(lang, "Friendly Creatures", "友好クリーチャー"),
            Self::Players => tr(lang, "Players", "プレイヤー"),
            Self::Ambient => tr(lang, "Ambient/Environment", "環境音"),
            Self::Voice => tr(lang, "Voice/Speech", "ボイス/スピーチ"),
        }
    }
}

/// Audio settings page state (volumes in percent `0..=100`).
///
/// One field per vanilla `SoundSource` (`avq`) bus, so a `soundCategory.*`
/// slider always has a persisted owner. `master` is `SoundBus::Master`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSettings {
    pub master: u8,
    pub music: u8,
    /// `soundCategory.record` — the jukebox/note-block bus (`avq.c`).
    pub record: u8,
    /// `soundCategory.weather` (`avq.d`).
    pub weather: u8,
    pub blocks: u8,
    pub hostile: u8,
    /// `soundCategory.neutral` (`avq.g`). Kept under its historical Megu
    /// name — the TOML key `volume_friendly` and every `client-gpu` read
    /// site use it.
    pub friendly: u8,
    /// `soundCategory.player` (`avq.h`).
    pub players: u8,
    /// `soundCategory.ambient` (`avq.i`).
    pub ambient: u8,
    /// `soundCategory.voice` (`avq.j`).
    pub voice: u8,
    /// `Options.directionalAudio` — vanilla's HRTF/panning toggle. Megu
    /// owns the *same* knob under this name so the Sound screen has one
    /// directional-audio row; the opt-in `SpatialAudioPreset` engine is a
    /// separate, stronger Megu extra.
    pub directional_audio: bool,
    /// Hard ceiling for the mixed buffer, percent `0..=100`. Vanilla ships
    /// no limiter, so `100` (unity) is the default and limiting engages
    /// only when the player dials it below 100.
    pub max_volume_cap: u8,
    /// Max instances of the same `(sound, cell)` per tick, `1..=32`.
    pub max_concurrent_same_sound: u8,
    /// `Proximity Voice` (`VCR1`) — the opt-in native spatial voice chat
    /// master switch. Default `false`: a pure-vanilla client captures no
    /// microphone, draws no voice HUD and sends no voice packets, and the
    /// two companion rows below stay off the Audio page entirely until
    /// the player turns this on.
    pub proximity_voice_enabled: bool,
    /// `Voice Mode` — `true` Push-to-Talk (mic open only while the
    /// [`KEYBIND_VOICE_PTT`] hold is down), `false` Voice Activity.
    pub voice_push_to_talk: bool,
    /// `Microphone` — `true` mutes local capture without leaving
    /// proximity voice, so the player keeps hearing nearby voices.
    pub voice_mic_muted: bool,
    /// Whisper channel — `true` routes speech to the nearest listener
    /// only, at reduced range. Default `false` (normal speak range).
    pub voice_whisper: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            // Pure vanilla `SoundOptionsScreen`: every bus, master and
            // music included, ships at unity gain, and the Megu limiter
            // sits at 100 % (off — nothing is attenuated). Dialing any bus
            // down, or the cap below 100, enables limiting from the live
            // slider value alone.
            master: 100,
            music: 100,
            record: 100,
            weather: 100,
            blocks: 100,
            hostile: 100,
            friendly: 100,
            players: 100,
            ambient: 100,
            voice: 100,
            directional_audio: false,
            max_volume_cap: 100,
            max_concurrent_same_sound: 4,
            // Pure vanilla by default: no microphone capture, no voice
            // HUD, no extra Audio rows. Turning `Proximity Voice` on is
            // the only way to reach the two companion toggles.
            proximity_voice_enabled: false,
            voice_push_to_talk: true,
            voice_mic_muted: false,
            voice_whisper: false,
        }
    }
}

impl AudioSettings {
    /// Read one bus in percent.
    pub const fn bus_percent(&self, bus: SoundBus) -> u8 {
        match bus {
            SoundBus::Master => self.master,
            SoundBus::Music => self.music,
            SoundBus::Record => self.record,
            SoundBus::Weather => self.weather,
            SoundBus::Blocks => self.blocks,
            SoundBus::Hostile => self.hostile,
            SoundBus::Neutral => self.friendly,
            SoundBus::Players => self.players,
            SoundBus::Ambient => self.ambient,
            SoundBus::Voice => self.voice,
        }
    }

    /// Write one bus in percent (clamped to `0..=100`).
    pub fn set_bus_percent(&mut self, bus: SoundBus, percent: u8) {
        let value = percent.min(100);
        match bus {
            SoundBus::Master => self.master = value,
            SoundBus::Music => self.music = value,
            SoundBus::Record => self.record = value,
            SoundBus::Weather => self.weather = value,
            SoundBus::Blocks => self.blocks = value,
            SoundBus::Hostile => self.hostile = value,
            SoundBus::Neutral => self.friendly = value,
            SoundBus::Players => self.players = value,
            SoundBus::Ambient => self.ambient = value,
            SoundBus::Voice => self.voice = value,
        }
    }

    /// The canonical `(master, categories[10])` gain pair the mixer applies
    /// — `categories` indexed by [`SoundBus::id`], each bus scaled only by
    /// its own slider (vanilla `SoundSource` gains multiply independently;
    /// `master` is folded in separately by the limiter path).
    ///
    /// This is the single owner of the percent→gain mapping; hosts apply
    /// it through `AudioRuntime::set_volume_profile`.
    pub fn category_gains(&self) -> (f32, [f32; 10]) {
        let to_gain = |percent: u8| f32::from(percent.min(100)) / 100.0;
        let mut categories = [1.0f32; 10];
        for bus in SoundBus::ALL {
            if bus == SoundBus::Master {
                continue;
            }
            categories[bus.id()] = to_gain(self.bus_percent(bus));
        }
        (to_gain(self.master), categories)
    }

    /// Intuitive readout for the loud-sound limiter: `OFF` at `100`,
    /// `Muted` at `0`, otherwise a Gentle/Medium/Strong band label with
    /// the equivalent attenuation in dB (`20·log10(cap)`), so the slider
    /// shows *how much* the guard turns loud sounds down instead of a
    /// bare percent.
    pub fn max_volume_cap_label(&self, lang: UiLang) -> String {
        let cap = self.max_volume_cap.min(100);
        if cap == 100 {
            return tr(lang, "OFF (No Limit)", "OFF（制限なし）").to_string();
        }
        if cap == 0 {
            return tr(lang, "Muted", "ミュート").to_string();
        }
        let (en, ja) = match cap {
            80..=99 => ("Gentle", "軽"),
            60..=79 => ("Medium", "中"),
            _ => ("Strong", "重"),
        };
        let db = 20.0 * (f32::from(cap) / 100.0).log10();
        format!("{} ({db:.1} dB)", tr(lang, en, ja))
    }
}
