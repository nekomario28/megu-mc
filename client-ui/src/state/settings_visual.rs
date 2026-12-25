// SPDX-License-Identifier: LGPL-3.0-or-later
//! Visual style, world effects, and key bindings.

use super::language::{tr, UiLang};

/// Quick shader controls. The host owns the full shaderpack option editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShaderQuickSettings {
    pub shaders_enabled: bool,
}

// ---------------------------------------------------------------------------
// Visual style & experience settings (zero-jargon, mistake-proof controls)
// ---------------------------------------------------------------------------

/// Built-in visual style preset. Three plain-language stops — no
/// confusing names (`Feather`) or jargon (`陰翳礼讃`) in the UI.
///
/// The ordering is deliberate: lightest first, richest last, with
/// `Vanilla` as the 100%-pure-vanilla default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VisualStylePreset {
    /// Pure vanilla rendering — nothing extra drawn (default).
    #[default]
    Vanilla,
    /// Full Megu lighting, shadows, reflections, and atmosphere.
    MeguNatural,
}

impl VisualStylePreset {
    /// All presets in their fixed cycle order.
    pub const ALL: [Self; 2] = [Self::Vanilla, Self::MeguNatural];

    pub fn next(self) -> Self {
        self.step(1)
    }

    /// Cycle forward (`dir > 0`) or backward (`dir < 0`) through [`Self::ALL`].
    pub fn step(self, dir: i32) -> Self {
        let i = Self::ALL.iter().position(|p| *p == self).unwrap_or(0) as i32;
        Self::ALL[(i + dir).rem_euclid(Self::ALL.len() as i32) as usize]
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Vanilla, UiLang::En) => "Vanilla",
            (Self::Vanilla, UiLang::Ja) => "バニラ",
            (Self::MeguNatural, _) => "Megu Natural",
        }
    }
}

/// Individual world-effect sub-toggles. The single `World Effects`
/// ON/OFF switch gates them all; these let a player keep e.g. water
/// ripples while dropping falling leaves without leaving the config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldEffectsDetail {
    pub water_splash: bool,
    pub ripples: bool,
    pub cherry_leaves: bool,
    pub autumn_leaves: bool,
    pub cold_breath: bool,
    pub night_sky: bool,
}

impl Default for WorldEffectsDetail {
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

/// The spatial-audio tracer always runs this many rays internally —
/// frame-budget pacing smooths the cost, so the UI offers a simple
/// ON/OFF with no ray-count dropdown.
pub const SPATIAL_AUDIO_3D_RAYS: u32 = 64;

/// The four clean two-way experience toggles plus the visual-style
/// preset. Every toggle is a plain `bool` — no four-level ladders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualStyleSettings {
    /// Built-in style preset (`Vanilla` by default).
    pub preset: VisualStylePreset,
    /// When the host installed an external Minecraft shader pack it
    /// always wins: `Some(name)` shows a status line and yields every
    /// built-in visual shader to it.
    pub external_shader_pack_name: Option<String>,
    /// `3D Blocks & Skins` — OFF/ON.
    pub blocks_and_skins_3d: bool,
    /// `World Effects` — OFF/ON master switch for [`Self::world_effects_detail`].
    pub world_effects: bool,
    /// Per-effect sub-toggles under the `World Effects` switch.
    pub world_effects_detail: WorldEffectsDetail,
    /// `3D Audio` — OFF/ON. Internally [`SPATIAL_AUDIO_3D_RAYS`] rays.
    pub spatial_audio_3d: bool,
    /// `Camera Motion` — OFF/ON, independent of every other effect and
    /// default `false` for motion-sickness safety.
    pub camera_micro_motion: bool,
    /// `3D Flora & Crops` — OFF/ON. Independent opt-in cubic flora and
    /// crop meshes; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub cubic_3d_flora: bool,
    /// `3D Blocks & Relief` — OFF/ON. Independent opt-in cubic block
    /// relief pass; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub cubic_3d_blocks: bool,
    /// `Hybrid Cubic Clouds` — OFF/ON. Independent opt-in upgrade of the
    /// cloud deck; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub hybrid_cubic_clouds: bool,
    /// `Stellar Night Sky` — OFF/ON. Independent opt-in starfield and
    /// Milky Way drama; freely combinable with [`VisualStylePreset::MeguNatural`].
    pub stellar_night_sky: bool,
}

/// Canonical translation key of Megu's own chunk-claims action — the
/// action id the Key Binds list, `options.txt`/`megu-client.toml` and the
/// host's input dispatch all agree on.
pub const KEYBIND_MEGU_CLAIMS: &str = "key.megu.claims";

/// Default binding of [`KEYBIND_MEGU_CLAIMS`] (canonical input name). `M`
/// is free in vanilla 1.21.1 (it only advances the debug-chart keys).
pub const KEYBIND_MEGU_CLAIMS_DEFAULT: &str = "KeyM";

/// Canonical translation key of the opt-in proximity-voice push-to-talk
/// hold — live only while `Proximity Voice` is on, and categorized under
/// `key.categories.megu` beside [`KEYBIND_MEGU_CLAIMS`] so it never
/// masquerades as a vanilla action.
pub const KEYBIND_VOICE_PTT: &str = "key.megu.voice_ptt";

/// Default binding of [`KEYBIND_VOICE_PTT`] — `V` is free in vanilla
/// 1.21.1 (nothing binds `KeyV` out of the box).
pub const KEYBIND_VOICE_PTT_DEFAULT: &str = "KeyV";

/// Canonical translation key of the proximity-voice microphone mute
/// toggle.
pub const KEYBIND_VOICE_MUTE: &str = "key.megu.voice_mute";

/// Default binding of [`KEYBIND_VOICE_MUTE`] — `N` is free in vanilla
/// 1.21.1 as well (no shipped `KeyMapping` binds it).
pub const KEYBIND_VOICE_MUTE_DEFAULT: &str = "KeyN";

/// UI mirror of the persisted physical gameplay bindings.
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

impl KeyBindings {
    pub fn get(&self, index: usize) -> Option<&str> {
        Some(String::as_str(match index {
            0 => &self.forward,
            1 => &self.back,
            2 => &self.left,
            3 => &self.right,
            4 => &self.jump,
            5 => &self.sneak,
            6 => &self.sprint,
            7 => &self.inventory,
            8 => &self.drop,
            9 => &self.swap_offhand,
            10 => &self.chat,
            11 => &self.command,
            12 => &self.zoom,
            13 => &self.camera_toggle,
            14 => &self.fullscreen,
            15 => &self.advancements,
            16 => &self.sort_inventory,
            _ => return None,
        }))
    }

    pub fn set(&mut self, index: usize, value: String) -> bool {
        let slot = match index {
            0 => &mut self.forward,
            1 => &mut self.back,
            2 => &mut self.left,
            3 => &mut self.right,
            4 => &mut self.jump,
            5 => &mut self.sneak,
            6 => &mut self.sprint,
            7 => &mut self.inventory,
            8 => &mut self.drop,
            9 => &mut self.swap_offhand,
            10 => &mut self.chat,
            11 => &mut self.command,
            12 => &mut self.zoom,
            13 => &mut self.camera_toggle,
            14 => &mut self.fullscreen,
            15 => &mut self.advancements,
            16 => &mut self.sort_inventory,
            _ => return false,
        };
        *slot = value;
        true
    }

    /// Index of the canonical `key.*` action id in the [`KeyBindings::get`] /
    /// [`KeyBindings::set`] order, or `None` when this struct does not store
    /// that action.
    ///
    /// The order is the wire order the controls UI and the host both use; the
    /// ids are the canonical translation keys, so one id names one slot
    /// everywhere (settings, `options.txt`, mod keybinds).
    pub fn index_of_id(&self, id: &str) -> Option<usize> {
        Some(match id {
            "key.forward" => 0,
            "key.back" => 1,
            "key.left" => 2,
            "key.right" => 3,
            "key.jump" => 4,
            "key.sneak" => 5,
            "key.sprint" => 6,
            "key.inventory" => 7,
            "key.drop" => 8,
            "key.swapOffhand" => 9,
            "key.chat" => 10,
            "key.command" => 11,
            "key.zoom" => 12,
            "key.togglePerspective" => 13,
            "key.fullscreen" => 14,
            "key.advancements" => 15,
            "key.sort_inventory" => 16,
            _ => return None,
        })
    }
}

impl Default for VisualStyleSettings {
    fn default() -> Self {
        Self {
            preset: VisualStylePreset::Vanilla,
            external_shader_pack_name: None,
            blocks_and_skins_3d: false,
            world_effects: false,
            world_effects_detail: WorldEffectsDetail::default(),
            spatial_audio_3d: false,
            camera_micro_motion: false,
            cubic_3d_flora: false,
            cubic_3d_blocks: false,
            hybrid_cubic_clouds: false,
            stellar_night_sky: false,
        }
    }
}

impl VisualStyleSettings {
    /// `true` while an external shader pack owns visual rendering and
    /// every built-in visual shader yields to it.
    pub fn builtin_shaders_yielded(&self) -> bool {
        self.external_shader_pack_name.is_some()
    }

    /// The clean status line shown while an external pack is active
    /// (`"External Shader Active: <name>"` / `"外部シェーダー優先中: <name>"`).
    pub fn external_shader_status(&self, lang: UiLang) -> Option<String> {
        self.external_shader_pack_name.as_ref().map(|name| {
            format!(
                "{}: {}",
                tr(lang, "External Shader Active", "外部シェーダー優先中"),
                name
            )
        })
    }
}
