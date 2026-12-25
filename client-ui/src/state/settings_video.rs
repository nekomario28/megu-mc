// SPDX-License-Identifier: LGPL-3.0-or-later
//! Video settings, presets, and the display slider constants.

use super::language::{tr, UiLang};
use megu_core::sys_metrics::{sample_host_metrics, CpuSampler};

// ---------------------------------------------------------------------------
// Settings model
// ---------------------------------------------------------------------------

/// Named graphics bundle (mirrors `client-app`'s preset semantics).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoPreset {
    Fast,
    #[default]
    Balanced,
    High,
    Ultra,
    /// At least one field was tuned away from a preset.
    Custom,
}

impl VideoPreset {
    pub const ALL: [Self; 5] = [
        Self::Fast,
        Self::Balanced,
        Self::High,
        Self::Ultra,
        Self::Custom,
    ];

    /// The next label in [`Self::ALL`], `Custom` included.
    ///
    /// This is the exhaustive label cycle. The Video tab's `Preset` row uses
    /// [`Self::next_bundle`] instead, so a click can never select `Custom`
    /// (which would apply nothing).
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    /// The next *real* bundle: `Fast -> Balanced -> High -> Ultra -> Fast`.
    ///
    /// The Video tab's `Preset` row uses this instead of [`Self::next`]:
    /// `Custom` is not a bundle a player can select, it is the marker that
    /// at least one field was tuned away from a bundle, so cycling into it
    /// would leave the row showing a preset that applies nothing. `Custom`
    /// therefore re-enters the cycle at `Fast`.
    pub fn next_bundle(self) -> Self {
        self.cycle_bundle(1)
    }

    /// Walk the four-bundle ring in either direction: `dir >= 0` forward
    /// (`Fast -> Balanced -> High -> Ultra`), `dir < 0` backward
    /// (`Ultra -> High -> Balanced -> Fast`). `Custom` re-enters the ring at
    /// `Fast` going forward and at `Ultra` going backward, so the first
    /// press after a hand-tuned setting always lands on a real bundle.
    pub fn cycle_bundle(self, dir: i32) -> Self {
        match (self, dir < 0) {
            (Self::Fast, false) => Self::Balanced,
            (Self::Balanced, false) => Self::High,
            (Self::High, false) => Self::Ultra,
            (Self::Ultra | Self::Custom, false) => Self::Fast,
            (Self::Fast | Self::Custom, true) => Self::Ultra,
            (Self::Balanced, true) => Self::Fast,
            (Self::High, true) => Self::Balanced,
            (Self::Ultra, true) => Self::High,
        }
    }

    /// The concrete settings this bundle writes, `None` for `Custom`
    /// (which owns no values of its own).
    ///
    /// This is the single source of truth for what a named preset means;
    /// [`VideoSettings::apply_preset`] and
    /// [`VideoSettings::matches_preset`] are both defined in terms of it, so
    /// the row's label, the applied values and the "is this still that
    /// preset?" test can never drift apart.
    pub const fn bundle(self) -> Option<VideoBundle> {
        match self {
            Self::Fast => Some(VideoBundle {
                view_distance: 8,
                smooth_lighting: false,
                clouds: CloudSetting::Fast,
                entity_shadows: false,
                lod: LodMode::Off,
            }),
            Self::Balanced => Some(VideoBundle {
                view_distance: 12,
                smooth_lighting: true,
                clouds: CloudSetting::Fancy,
                entity_shadows: true,
                lod: LodMode::Off,
            }),
            Self::High => Some(VideoBundle {
                view_distance: 16,
                smooth_lighting: true,
                clouds: CloudSetting::Fancy,
                entity_shadows: true,
                lod: LodMode::Medium,
            }),
            Self::Ultra => Some(VideoBundle {
                view_distance: 24,
                smooth_lighting: true,
                clouds: CloudSetting::Fancy,
                entity_shadows: true,
                lod: LodMode::Far,
            }),
            Self::Custom => None,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Fast, UiLang::En) => "Fast",
            (Self::Balanced, UiLang::En) => "Balanced",
            (Self::High, UiLang::En) => "High",
            (Self::Ultra, UiLang::En) => "Ultra",
            (Self::Custom, UiLang::En) => "Custom",
            (Self::Fast, UiLang::Ja) => "高速",
            (Self::Balanced, UiLang::Ja) => "バランス",
            (Self::High, UiLang::Ja) => "高",
            (Self::Ultra, UiLang::Ja) => "最高",
            (Self::Custom, UiLang::Ja) => "カスタム",
        }
    }
}

/// The video fields one named [`VideoPreset`] owns, as a value.
///
/// Splitting the bundle out of [`VideoSettings`] lets the four named presets
/// be compared, applied and audited without cloning a whole settings struct
/// (which also carries host facts like the detected RAM total).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoBundle {
    /// View distance in chunks, inside `MIN_VIEW_DISTANCE..=MAX_VIEW_DISTANCE`.
    pub view_distance: u8,
    /// Vanilla `Options.smoothCamera`-style smooth (interpolated) lighting.
    pub smooth_lighting: bool,
    /// Cloud deck detail (`Off`/`Fast`/`Fancy`).
    pub clouds: CloudSetting,
    /// Vanilla `Options.entityShadows`.
    pub entity_shadows: bool,
    /// Extended far-plane / haze tier.
    pub lod: LodMode,
}

/// Far-plane/haze tier beyond full-detail view distance.
///
/// TODO(W12-LOD): this currently only widens `camera.far` (and the
/// matching haze falloff) — it draws no LOD geometry. Real LOD columns
/// should come from `client-port/src/lod.rs` `summarize_column` output
/// (already summarized by `client-app`'s `LodManager`); wire those cells
/// into the renderer before re-advertising this as "LOD".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LodMode {
    /// No extended far plane.
    #[default]
    Off,
    /// Far plane out to 64 chunks.
    Medium,
    /// Far plane out to 128 chunks.
    Far,
}

impl LodMode {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Medium,
            Self::Medium => Self::Far,
            Self::Far => Self::Off,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Off, UiLang::En) => "Off",
            (Self::Medium, UiLang::En) => "Medium (64c)",
            (Self::Far, UiLang::En) => "Far (128c)",
            (Self::Off, UiLang::Ja) => "オフ",
            (Self::Medium, UiLang::Ja) => "中 (64c)",
            (Self::Far, UiLang::Ja) => "遠 (128c)",
        }
    }
}

/// GPU pipeline preference (mirrors `client-port`'s negotiation order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuBackend {
    /// Negotiate from hardware capabilities.
    #[default]
    Auto,
    /// Require task+mesh shader path.
    MeshShader,
    /// Require compute culling + multi-draw-indirect-count.
    ComputeIndirect,
    /// Plain vertex pipeline; always available.
    Classic,
    /// Minimal-hardware path for legacy iGPUs (GL 3.3 / Vulkan 1.1).
    ClassicLowSpec,
}

impl GpuBackend {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::MeshShader,
            Self::MeshShader => Self::ComputeIndirect,
            Self::ComputeIndirect => Self::Classic,
            Self::Classic => Self::ClassicLowSpec,
            Self::ClassicLowSpec => Self::Auto,
        }
    }

    pub const fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Auto, UiLang::En) => "Auto",
            (Self::MeshShader, UiLang::En) => "Mesh Shader",
            (Self::ComputeIndirect, UiLang::En) => "Compute",
            (Self::Classic, UiLang::En) => "Classic",
            (Self::ClassicLowSpec, UiLang::En) => "Low-Spec",
            (Self::Auto, UiLang::Ja) => "自動",
            (Self::MeshShader, UiLang::Ja) => "メッシュ",
            (Self::ComputeIndirect, UiLang::Ja) => "コンピュート",
            (Self::Classic, UiLang::Ja) => "クラシック",
            (Self::ClassicLowSpec, UiLang::Ja) => "低スペック",
        }
    }
}

/// Sentinel `fps_cap` for matching the OS/monitor refresh rate.
pub const FPS_CAP_MATCH_MONITOR: u32 = u32::MAX;
/// Sentinel `fps_cap` for uncapped rendering.
pub const FPS_CAP_UNLIMITED: u32 = 0;
/// Vanilla 1.21.1 `Options.framerateLimit` manual stops (`10..=250`, step 10),
/// followed by `Match Monitor` ([`FPS_CAP_MATCH_MONITOR`]) and `Unlimited` (`0`).
pub const FPS_CAP_STEPS: [u32; 27] = [
    10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160, 170, 180, 190, 200,
    210, 220, 230, 240, 250, FPS_CAP_MATCH_MONITOR, FPS_CAP_UNLIMITED,
];
/// Smallest accepted custom FPS cap (`0` also means unlimited).
pub const CUSTOM_FPS_MIN: u32 = 10;
/// Largest accepted custom FPS cap.
pub const CUSTOM_FPS_MAX: u32 = 2000;
/// Selectable background-FPS values: throttle to 15 or disable (`0`).
pub const BACKGROUND_FPS_STEPS: [u16; 2] = [15, 0];

/// Minimum view distance (chunks).
pub const MIN_VIEW_DISTANCE: u8 = 6;
/// Maximum view distance (chunks).
pub const MAX_VIEW_DISTANCE: u8 = 32;
/// Chat history ring bounds (lines).
pub const MIN_CHAT_HISTORY: usize = 100;
pub const MAX_CHAT_HISTORY: usize = 5000;
/// Sound-coalescing cap bounds.
pub const MIN_CONCURRENT_SAME_SOUND: u8 = 1;
pub const MAX_CONCURRENT_SAME_SOUND: u8 = 32;
/// Host-RAM cache-budget slider step (MiB). `0` on the setting is `Auto`;
/// every other stop adds one step up to the detected host total — there
/// is deliberately no artificial ceiling below it.
pub const RAM_BUDGET_STEP_MIB: u32 = 512;
/// Fallback total host RAM (MiB) when `megu_core::sys_metrics` cannot
/// detect it (tests, unknown platforms).
pub const DEFAULT_HOST_TOTAL_RAM_MIB: u32 = 8192;
/// Vanilla `Options.menuBackgroundBlurriness` bounds: the shipped
/// `options.txt` value is `5` inside the `0..=10` int range.
pub const MENU_BLUR_BLURRINESS_DEFAULT: u32 = 5;
pub const MENU_BLUR_BLURRINESS_MAX: u32 = 10;

/// Total host RAM in MiB via `megu_core::sys_metrics`, falling back to
/// [`DEFAULT_HOST_TOTAL_RAM_MIB`] when the platform probe reports
/// nothing. The probe is fail-safe: it never panics and simply yields
/// `None` fields on unsupported platforms.
pub fn detect_host_total_ram_mib() -> u32 {
    let mut probe = CpuSampler::new();
    sample_host_metrics(&mut probe)
        .mem_total_mib
        .and_then(|mib| u32::try_from(mib).ok())
        .filter(|&mib| mib > 0)
        .unwrap_or(DEFAULT_HOST_TOTAL_RAM_MIB)
}

/// Cloud draw mode (mirrors `ClientSettings.clouds` / vanilla
/// `options.txt` `clouds`): `Off` draws nothing, `Fast` keeps the single
/// vanilla deck, `Fancy` allows the richer layered decks under the Megu
/// visual styles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudSetting {
    /// No cloud decks.
    Off,
    /// Single vanilla cubic deck.
    Fast,
    /// Full deck detail (default).
    #[default]
    Fancy,
}

impl CloudSetting {
    /// All values in cycle order.
    pub const ALL: [Self; 3] = [Self::Off, Self::Fast, Self::Fancy];

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn label(self, lang: UiLang) -> &'static str {
        match (self, lang) {
            (Self::Off, UiLang::En) => "Off",
            (Self::Off, UiLang::Ja) => "オフ",
            (Self::Fast, UiLang::En) => "Fast",
            (Self::Fast, UiLang::Ja) => "高速",
            (Self::Fancy, UiLang::En) => "Fancy",
            (Self::Fancy, UiLang::Ja) => "描画優先",
        }
    }
}

/// `Options.attackIndicator` (`ffx`) as the UI cycles it.
///
/// Vanilla `Gui.renderCrosshair` reads it twice: `OFF` skips the
/// crosshair-adjacent attack plate, `CROSSHAIR` draws
/// `hud/crosshair_attack_indicator_*` under the crosshair, `HOTBAR` moves
/// the same gauge into the hotbar's right end (`Gui.renderItemHotbar`).
/// The numeric ids are the wire/codec ids (`options.txt` `attackIndicator`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttackIndicator {
    /// `ffx.a` — no indicator.
    Off,
    /// `ffx.b` — the shipped default.
    #[default]
    Crosshair,
    /// `ffx.c` — the hotbar gauge.
    Hotbar,
}

impl AttackIndicator {
    /// Every constant in `ffx` declaration order.
    pub const ALL: [Self; 3] = [Self::Off, Self::Crosshair, Self::Hotbar];

    /// Decode the stored `options.txt`/`VanillaOptions` id.
    pub const fn from_id(id: u8) -> Self {
        match id {
            0 => Self::Off,
            2 => Self::Hotbar,
            _ => Self::Crosshair,
        }
    }

    /// The stored id (`ffx` ordinal).
    pub const fn id(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Crosshair => 1,
            Self::Hotbar => 2,
        }
    }

    /// `CycleButton` step, wrapping like vanilla.
    pub fn step(self, dir: i32) -> Self {
        let index = Self::ALL
            .iter()
            .position(|v| *v == self)
            .unwrap_or(Self::ALL.len() - 1) as i32;
        let next = (index + dir).rem_euclid(Self::ALL.len() as i32);
        Self::ALL[next as usize]
    }

    /// `options.attackIndicator.*` value text.
    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Off => tr(lang, "OFF", "オフ"),
            Self::Crosshair => tr(lang, "Crosshair", "クロスヘア"),
            Self::Hotbar => tr(lang, "Hotbar", "ホットバー"),
        }
    }

    /// `true` while the crosshair-adjacent plate may paint.
    pub const fn draws_crosshair_plate(self) -> bool {
        matches!(self, Self::Crosshair)
    }

    /// `true` while the hotbar gauge may paint.
    pub const fn draws_hotbar_gauge(self) -> bool {
        matches!(self, Self::Hotbar)
    }
}

/// Video settings page state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoSettings {
    pub preset: VideoPreset,
    /// `6..=32` chunks.
    pub view_distance: u8,
    pub lod: LodMode,
    pub gpu_backend: GpuBackend,
    /// `0` = unlimited; otherwise `10..=2000` fps.
    pub fps_cap: u32,
    /// `15` = throttle unfocused window, `0` = no throttling.
    pub background_fps: u16,
    pub vsync: bool,
    pub smooth_lighting: bool,
    /// Cloud deck detail (`Off`/`Fast`/`Fancy`, default `Fancy`).
    pub clouds: CloudSetting,
    /// Vanilla `Options.entityShadows` (`Shadows`, default `true`; the
    /// `Fast` preset drops it). Arms the sun/moon shadow map; the invented
    /// ground quads under entities follow the `Megu Natural` visual style
    /// instead, never this toggle.
    pub entity_shadows: bool,
    /// Eye-comfort exposure limiter (soft glow instead of glare on
    /// snow/sand/stacked torches). Default `false`: vanilla has no such
    /// shoulder, so "no configuration" must mean vanilla.
    pub comfort_exposure: bool,
    /// Dynamic colored lights from Vanilla + Redstone + modded
    /// blocks/items/mobs. Default `false`: vanilla 1.21.1 lights the world
    /// with the baked lightmap alone, so colored block lights stay opt-in.
    pub dynamic_lights: bool,
    /// 3D & 2D enchanted item/armor shimmer. Default `true`.
    pub enchantment_glint: bool,
    /// Soft indirect bounce & hemisphere reflection so shadowed surfaces
    /// never drop to pitch black. Default `false`: vanilla shades them with
    /// the lightmap alone.
    pub indirect_light_bounce: bool,
    /// Opt-in realistic shadow-light gameplay for Singleplayer / Friends
    /// Host worlds (mob spawning, undead daylight burn, crop growth,
    /// dynamic-light spawn suppression). Remote servers keep their host
    /// settings. Default `false`.
    pub directional_shadow_gameplay: bool,
    /// Opt-in O(1) unloaded-chunk catch-up for Singleplayer / Friends
    /// Host worlds (furnaces, crops, headless factories tick while their
    /// chunk stays unloaded). Remote servers keep their host settings.
    /// Default `false`.
    pub lazy_catchup_gameplay: bool,
    /// Opt-in lazy cave meshing (Megu Settings → Video): unreachable
    /// sections stay queued instead of meshing eagerly. Default `false`
    /// pending central measurement.
    pub lazy_cave_meshing: bool,
    /// Free host-RAM cache budget in MiB (`ram_budget_mib`): `0` = Auto
    /// lets the runtime pick a sane share of the detected host RAM;
    /// `> 0` caps how much RAM the chunk/asset caches may hold. The live
    /// OOM guard trims distant caches early whenever host available RAM
    /// drops low, so a high cap can never get the process OOM-killed —
    /// the budget never pre-allocates anything.
    pub ram_budget_mib: u32,
    /// Detected total host RAM in MiB — populated from
    /// [`detect_host_total_ram_mib`] ([`DEFAULT_HOST_TOTAL_RAM_MIB`]
    /// fallback). Bounds the [`Self::ram_budget_mib`] slider; not a
    /// persisted setting.
    pub host_total_ram_mib: u32,
    /// Safely detected OS monitor refresh rate in Hz (populated by the
    /// window host from `winit`'s active monitor handle); not persisted.
    pub detected_monitor_hz: Option<u32>,
    /// Vanilla `Options.menuBackgroundBlurriness` — the `0..=10` int
    /// option `GameRenderer.processBlurEffect` feeds to the blur
    /// post-chain's `Radius` uniform. `0` disables the menu-background
    /// blur; the shipped default is `5`.
    pub menu_background_blurriness: u32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            preset: VideoPreset::Balanced,
            view_distance: 12,
            lod: LodMode::Off,
            gpu_backend: GpuBackend::Auto,
            fps_cap: 0,
            background_fps: 15,
            vsync: true,
            smooth_lighting: true,
            clouds: CloudSetting::Fancy,
            entity_shadows: true,
            comfort_exposure: false,
            dynamic_lights: false,
            enchantment_glint: true,
            indirect_light_bounce: false,
            directional_shadow_gameplay: false,
            lazy_catchup_gameplay: false,
            lazy_cave_meshing: false,
            ram_budget_mib: 0,
            host_total_ram_mib: detect_host_total_ram_mib(),
            detected_monitor_hz: None,
            menu_background_blurriness: MENU_BLUR_BLURRINESS_DEFAULT,
        }
    }
}

impl VideoSettings {
    /// Apply a named preset bundle: every field in
    /// [`VideoPreset::bundle`] is written from it, and `preset` records the
    /// selection.
    ///
    /// Field ownership is deliberately narrow. The bundle owns only
    /// [`view_distance`](Self::view_distance),
    /// [`smooth_lighting`](Self::smooth_lighting), [`clouds`](Self::clouds),
    /// [`entity_shadows`](Self::entity_shadows) and [`lod`](Self::lod); every
    /// opt-in extra ([`comfort_exposure`](Self::comfort_exposure),
    /// [`dynamic_lights`](Self::dynamic_lights),
    /// [`indirect_light_bounce`](Self::indirect_light_bounce), the gameplay
    /// optimizations, the RAM budget, the frame cap and the backend) keeps
    /// the player's value, so picking `Balanced` on a vanilla-fresh client
    /// still leaves every invented effect off. `Custom` owns no values: it
    /// only records that the player tuned something by hand.
    pub fn apply_preset(&mut self, preset: VideoPreset) {
        if let Some(bundle) = preset.bundle() {
            self.view_distance = bundle.view_distance;
            self.smooth_lighting = bundle.smooth_lighting;
            self.clouds = bundle.clouds;
            self.entity_shadows = bundle.entity_shadows;
            self.lod = bundle.lod;
        }
        self.preset = preset;
    }

    /// `true` while every bundle-owned field still equals `preset`'s
    /// [`VideoPreset::bundle`]. `Custom` owns no values, so it only matches
    /// itself.
    pub fn matches_preset(&self, preset: VideoPreset) -> bool {
        match preset.bundle() {
            Some(bundle) => {
                bundle.view_distance == self.view_distance
                    && bundle.smooth_lighting == self.smooth_lighting
                    && bundle.clouds == self.clouds
                    && bundle.entity_shadows == self.entity_shadows
                    && bundle.lod == self.lod
            }
            None => self.preset == VideoPreset::Custom,
        }
    }

    /// Slider step index closest to the current `fps_cap`.
    pub fn fps_step_index(&self) -> usize {
        if self.fps_cap == FPS_CAP_UNLIMITED {
            return FPS_CAP_STEPS.len() - 1;
        }
        if self.fps_cap == FPS_CAP_MATCH_MONITOR {
            return FPS_CAP_STEPS.len() - 2;
        }
        FPS_CAP_STEPS
            .iter()
            .position(|&s| s == self.fps_cap)
            .unwrap_or_else(|| {
                // Custom value: nearest numeric stop for the slider thumb.
                FPS_CAP_STEPS
                    .iter()
                    .enumerate()
                    .filter(|(_, &s)| s != FPS_CAP_UNLIMITED && s != FPS_CAP_MATCH_MONITOR)
                    .min_by_key(|(_, &s)| s.abs_diff(self.fps_cap))
                    .map(|(i, _)| i)
                    .unwrap_or(FPS_CAP_STEPS.len() - 1)
            })
    }

    /// Display string for the current cap (`"Monitor (144Hz)"` / `"Unlimited"` / numeric).
    pub fn fps_cap_label(&self, lang: UiLang) -> String {
        match self.fps_cap {
            FPS_CAP_UNLIMITED => tr(lang, "Unlimited", "無制限").to_string(),
            FPS_CAP_MATCH_MONITOR => match self.detected_monitor_hz {
                Some(hz) => format!("{} ({hz}Hz)", tr(lang, "Monitor", "モニター")),
                None => tr(lang, "Match Monitor", "モニターに合わせる").to_string(),
            },
            v => v.to_string(),
        }
    }

    /// Slider fraction `0.0..=1.0` for [`Self::ram_budget_mib`]: `0`
    /// (Auto) sits at the left edge, the detected host total at `1.0`.
    pub fn ram_budget_frac(&self) -> f32 {
        let host = self.host_total_ram_mib.max(1) as f32;
        (self.ram_budget_mib as f32 / host).clamp(0.0, 1.0)
    }

    /// Snap a slider fraction `0.0..=1.0` onto the
    /// [`RAM_BUDGET_STEP_MIB`] stop grid (`0` stays Auto); the result is
    /// clamped to `0..=host_total_ram_mib`.
    pub fn set_ram_budget_frac(&mut self, frac: f32) {
        let host = self.host_total_ram_mib.max(1);
        let raw = (frac.clamp(0.0, 1.0) * host as f32).round() as u32;
        let steps = (f64::from(raw) / f64::from(RAM_BUDGET_STEP_MIB)).round() as u32;
        self.ram_budget_mib = steps.saturating_mul(RAM_BUDGET_STEP_MIB).min(host);
    }

    /// Arrow-key/click step for [`Self::ram_budget_mib`]: `dir` moves one
    /// [`RAM_BUDGET_STEP_MIB`] stop; `0` (Auto) is the bottom stop and
    /// the detected host total the top one.
    pub fn ram_budget_step(&self, dir: i32) -> u32 {
        let host = self.host_total_ram_mib.max(1);
        let max_index = i64::from(host.div_ceil(RAM_BUDGET_STEP_MIB));
        let index = if self.ram_budget_mib == 0 {
            0
        } else {
            i64::from(self.ram_budget_mib.div_ceil(RAM_BUDGET_STEP_MIB))
        };
        let next = (index + i64::from(dir)).clamp(0, max_index);
        if next <= 0 {
            0
        } else {
            (next as u32).saturating_mul(RAM_BUDGET_STEP_MIB).min(host)
        }
    }

    /// Human-readable budget readout: `Auto` at `0`, otherwise the size
    /// in GB (MiB below 1 GiB), suffixed with an OS-RAM caution only
    /// when the budget exceeds 80% of the detected host total.
    pub fn ram_budget_label(&self, lang: UiLang) -> String {
        let mib = self.ram_budget_mib;
        if mib == 0 {
            return tr(lang, "Auto", "自動（おすすめ）").to_string();
        }
        let size = if mib < 1024 {
            format!("{mib} MiB")
        } else {
            format!("{:.1} GB", f64::from(mib) / 1024.0)
        };
        if u64::from(mib) * 100 > u64::from(self.host_total_ram_mib.max(1)) * 80 {
            format!("{size}{}", tr(lang, " (! OS RAM)", " (! OS RAM不足)"))
        } else {
            size
        }
    }

    /// Slider fraction `0.0..=1.0` for [`Self::menu_background_blurriness`]
    /// across the vanilla `0..=10` int range.
    pub fn menu_blur_frac(&self) -> f32 {
        (self
            .menu_background_blurriness
            .min(MENU_BLUR_BLURRINESS_MAX) as f32
            / MENU_BLUR_BLURRINESS_MAX as f32)
            .clamp(0.0, 1.0)
    }

    /// Snap a slider fraction `0.0..=1.0` onto the `0..=10` stop grid.
    pub fn set_menu_blur_frac(&mut self, frac: f32) {
        self.menu_background_blurriness =
            (frac.clamp(0.0, 1.0) * MENU_BLUR_BLURRINESS_MAX as f32).round() as u32;
    }

    /// Arrow-key step for [`Self::menu_background_blurriness`]: `dir`
    /// moves one stop inside `0..=10`.
    pub fn menu_blur_step(&self, dir: i32) -> u32 {
        (self.menu_background_blurriness as i32 + dir).clamp(0, MENU_BLUR_BLURRINESS_MAX as i32)
            as u32
    }
}
