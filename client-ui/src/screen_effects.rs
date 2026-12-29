// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 gameplay screen-overlay state and shapes.
//!
//! Every constant and formula here is taken from the shipped client
//! bytecode (`Gui`, `GameRenderer`, `LocalPlayer`, `Options`); the owning
//! method is named on each item. Kept in `megu-client-ui` because
//! [`crate::state::HudScreenOverlay`] is the contract `client-gpu` reads and
//! because the crate is dependency-free, so the maths can be pinned by fast
//! unit tests without building the renderer.
//!
//! Two independent vanilla channels live here, and they must never be
//! conflated (the pre-fix renderer routed both into one portal band):
//!
//! * `LocalPlayer.spinningEffectIntensity` — the *distortion* intensity.
//!   `GameRenderer.render` reads it for the confusion overlay, `Gui`
//!   reads it for the Nether-portal overlay, and the two gates are
//!   mutually exclusive (`hasEffect(CONFUSION)`), so an item can only
//!   ever feed one of them.
//! * `Gui.vignetteBrightness` — the *darkness* vignette, a brightness
//!   follower that only ever approaches `1 - light brightness`.
//!
//! Nothing here reads a thunder/lightning flash: vanilla's lightning
//! *brightens* the sky (`atmosphere`) and never touches either channel.
//! A flash therefore cannot latch a darkening vignette by construction.

/// `Gui.updateVignetteBrightness` approach rate, per 20 Hz game tick.
pub const VIGNETTE_BRIGHTNESS_STEP: f32 = 0.01;

/// `LocalPlayer.handleConfusionTransitionEffect` portal ramp: `1/80` per
/// tick, i.e. the 80-tick vanilla Nether-portal wait.
pub const PORTAL_SPINNING_STEP: f32 = 0.0125;

/// Confusion ramp while the effect still has more than
/// [`CONFUSION_RAMP_LIMIT_TICKS`] left: `1/150` per tick.
pub const CONFUSION_SPINNING_STEP: f32 = 1.0 / 150.0;

/// Decay used once neither ramp branch applies.
pub const SPINNING_END_STEP: f32 = -0.05;

/// `MobEffectInstance.endsWithin(60)`: at or below this remaining
/// duration the confusion ramp stops and the overlay starts to fade.
pub const CONFUSION_RAMP_LIMIT_TICKS: i32 = 60;

/// `Gui.renderConfusionOverlay` colour multiplier, before the intensity
/// scale (`setColor(0.2F, 0.4F, 0.2F, 1.0F)` written as `* partialTick`).
pub const CONFUSION_RGB: [f32; 3] = [0.2, 0.4, 0.2];

/// `Mth.lerp(intensity, 2.0F, 1.0F)`: the confusion pose scale at zero and
/// at full intensity.
pub const CONFUSION_SCALE_MAX: f32 = 2.0;
pub const CONFUSION_SCALE_MIN: f32 = 1.0;

/// `Gui.renderPortalOverlay` alpha curve: below `1.0` the caller alpha is
/// raised to the fourth power and remapped to `0.2..=1.0`.
pub const PORTAL_OVERLAY_ALPHA_MIN: f32 = 0.2;
pub const PORTAL_OVERLAY_ALPHA_SPAN: f32 = 0.8;

/// `Options.screenEffectScale` default: vanilla ships "Distortion Effects"
/// at 100 %, and [`confusion_overlay_alpha`] is zero there — the wobble in
/// `GameRenderer.renderLevel` carries the effect instead.
pub const SCREEN_EFFECT_SCALE_DEFAULT: f32 = 1.0;

/// `Options.darknessEffectScale` (`bX`) default: vanilla ships "Darkness
/// Pulsing" at 100 %.
pub const DARKNESS_EFFECT_SCALE_DEFAULT: f32 = 1.0;

/// `LivingEntity.getTicksRequiredToFreeze()` — the powder-snow divisor.
pub const TICKS_REQUIRED_TO_FREEZE: i32 = 140;

/// `GameRenderer.displayItemActivation`: duration of the Totem of Undying
/// screen-activation animation in 20 Hz game ticks (`40` ticks = 2.0 s).
pub const TOTEM_ACTIVATION_TICKS: u16 = 40;

/// Per-20 Hz-tick inputs for [`ScreenEffectsState`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenEffectInput {
    /// `PortalProcessor` holds an active Nether-portal transition.
    pub in_nether_portal: bool,
    /// The local player has `MobEffects.CONFUSION`.
    pub has_confusion: bool,
    /// `MobEffectInstance.getDuration()` of the confusion effect (`-1` is
    /// the protocol's infinite sentinel).
    pub confusion_duration_ticks: i32,
    /// `1.0 - LightTexture.getBrightness(dimension, maxLocalRawBrightness)`
    /// at the camera entity's block position, clamped to `0.0..=1.0`.
    pub vignette_target: f32,
}

/// Negative-input clamp for a `0.0..=1.0` ratio.
fn level(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// `1.0 - LightTexture.getBrightness(..)`: the darkness the vignette
/// approaches. A fully lit block (brightness `1.0`) targets `0.0`.
pub fn vignette_target_from_brightness(brightness: f32) -> f32 {
    level(1.0 - level(brightness))
}

/// `LocalPlayer.spinningEffectIntensity`, `Gui.vignetteBrightness`, and
/// `GameRenderer.itemActivationTicks`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenEffectsState {
    spinning_effect_intensity: f32,
    vignette_brightness: f32,
    totem_activation_ticks: u16,
}

impl ScreenEffectsState {
    /// Advance `ticks` game ticks. Callers run this from the 20 Hz
    /// accumulator, never per frame: both vanilla updates live in tick
    /// methods, and running them at frame rate would over-speed the decay.
    pub fn tick(&mut self, ticks: u32, input: &ScreenEffectInput) {
        for _ in 0..ticks {
            self.tick_once(input);
        }
    }

    fn tick_once(&mut self, input: &ScreenEffectInput) {
        let mut step = 0.0f32;
        if input.in_nether_portal {
            step = PORTAL_SPINNING_STEP;
        } else if input.has_confusion && !ends_within(input.confusion_duration_ticks) {
            step = CONFUSION_SPINNING_STEP;
        } else if self.spinning_effect_intensity > 0.0 {
            step = SPINNING_END_STEP;
        }
        self.spinning_effect_intensity = (self.spinning_effect_intensity + step).clamp(0.0, 1.0);

        let target = level(input.vignette_target);
        self.vignette_brightness =
            (self.vignette_brightness + (target - self.vignette_brightness) * VIGNETTE_BRIGHTNESS_STEP)
                .clamp(0.0, 1.0);
        self.totem_activation_ticks = self.totem_activation_ticks.saturating_sub(1);
    }

    /// Trigger Vanilla `GameRenderer.displayItemActivation` (40 ticks).
    pub fn display_item_activation(&mut self) {
        self.totem_activation_ticks = TOTEM_ACTIVATION_TICKS;
    }

    /// Remaining `GameRenderer.itemActivationTicks` (`0..=40`).
    pub fn totem_activation_ticks(&self) -> u16 {
        self.totem_activation_ticks
    }

    /// Exact Vanilla `GameRenderer.renderItemActivationAnimation` curve:
    /// returns `Some((alpha, scale))` while the totem activation overlay is
    /// active, or `None` when inactive.
    pub fn totem_activation_alpha_and_scale(&self, partial_tick: f32) -> Option<(f32, f32)> {
        if self.totem_activation_ticks == 0 {
            return None;
        }
        let partial = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let elapsed = (TOTEM_ACTIVATION_TICKS.saturating_sub(self.totem_activation_ticks)) as f32;
        let t = (elapsed + partial) / TOTEM_ACTIVATION_TICKS as f32;
        let t2 = t * t;
        let t3 = t * t2;
        let curve = 10.25 * t3 * t2 - 24.95 * t2 * t2 + 25.5 * t3 - 13.8 * t2 + 4.0 * t;
        let theta = curve * std::f32::consts::PI;
        let scale = 50.0 + 175.0 * theta.sin();
        let alpha = (1.0 - t).clamp(0.0, 1.0);
        Some((alpha, scale))
    }

    /// `LocalPlayer.spinningEffectIntensity`, `0.0..=1.0`.
    pub fn spinning_effect_intensity(&self) -> f32 {
        self.spinning_effect_intensity
    }

    /// `Gui.vignetteBrightness`, `0.0..=1.0`: the darkening strength the
    /// vignette texture is multiplied by.
    pub fn vignette_brightness(&self) -> f32 {
        self.vignette_brightness
    }
}

/// `MobEffectInstance.endsWithin(60)` minus the infinite-duration
/// exemption: an infinite effect is never "ending within" anything.
fn ends_within(duration_ticks: i32) -> bool {
    (0..=CONFUSION_RAMP_LIMIT_TICKS).contains(&duration_ticks)
}

/// `GameRenderer.render`'s confusion bridge:
/// `if (intensity > 0 && hasEffect(CONFUSION) && scale < 1.0)`
/// `renderConfusionOverlay(g, intensity * (1.0 - scale))`.
///
/// The result is both the blit's colour multiplier and — through
/// [`confusion_overlay_scale`] — its pose scale.
pub fn confusion_overlay_alpha(
    spinning_effect_intensity: f32,
    has_confusion: bool,
    screen_effect_scale: f32,
) -> f32 {
    if !has_confusion || !screen_effect_scale.is_finite() {
        return 0.0;
    }
    let intensity = level(spinning_effect_intensity);
    let scale = level(screen_effect_scale);
    if intensity <= 0.0 || scale >= 1.0 {
        return 0.0;
    }
    intensity * (1.0 - scale)
}

/// `Mth.lerp(intensity, 2.0F, 1.0F)`: the pose scale the nausea sprite is
/// sampled at, so zero intensity magnifies it 2× and full intensity shows
/// the whole sprite.
pub fn confusion_overlay_scale(intensity: f32) -> f32 {
    let t = level(intensity);
    CONFUSION_SCALE_MAX + (CONFUSION_SCALE_MIN - CONFUSION_SCALE_MAX) * t
}

/// `setColor(0.2F * intensity, 0.4F * intensity, 0.2F * intensity, 1.0F)`.
pub fn confusion_overlay_rgb(intensity: f32) -> [f32; 3] {
    let t = level(intensity);
    [
        CONFUSION_RGB[0] * t,
        CONFUSION_RGB[1] * t,
        CONFUSION_RGB[2] * t,
    ]
}

/// `Gui.renderCameraOverlays`' portal gate plus
/// `Gui.renderPortalOverlay`'s alpha curve.
///
/// The Nether-portal channel is gated on `!hasEffect(CONFUSION)`, which is
/// what makes confusion and portal mutually exclusive in vanilla.
pub fn portal_overlay_alpha(spinning_effect_intensity: f32, has_confusion: bool) -> f32 {
    if has_confusion {
        return 0.0;
    }
    let alpha = level(spinning_effect_intensity);
    if alpha <= 0.0 {
        return 0.0;
    }
    if alpha >= 1.0 {
        return 1.0;
    }
    alpha * alpha * alpha * alpha * PORTAL_OVERLAY_ALPHA_SPAN + PORTAL_OVERLAY_ALPHA_MIN
}

/// One texel's contribution to the multiplicative vignette: vanilla blends
/// with `blendFuncSeparate(ZERO, ONE_MINUS_SRC_COLOR, ONE, ZERO)`, so the
/// framebuffer is scaled by `1 - texel * brightness`.
///
/// An alpha-over black of the same value is numerically identical for an
/// opaque frame, which is what lets the single composite pass reproduce it
/// without a second blend state: `rgb * (1 - a)` == `rgb + (0 - rgb) * a`.
pub fn vignette_darken_amount(texel_luma: f32, brightness: f32) -> f32 {
    level(texel_luma) * level(brightness)
}

/// `GameRenderer.renderLevel`'s darkness pulse:
/// `Mth.lerp(partialTick, lastDarkenWorldAmount, darkenWorldAmount) *
/// options.darknessEffectScale().get()`.
///
/// `darken_world_amount` is the raw Warden-effect pulse the caller already
/// tracks; `darkness_effect_scale` is the accessibility slider. `0` fully
/// disables the pulse (vanilla draws nothing at `f3 <= 0`), `1` is
/// vanilla's untouched pulse.
pub fn darkness_pulse_alpha(darken_world_amount: f32, darkness_effect_scale: f32) -> f32 {
    level(darken_world_amount) * level(darkness_effect_scale)
}

/// The vignette multiplier with `Options.darknessEffectScale` applied: the
/// same `1 - texel * brightness` product as [`vignette_darken_amount`],
/// scaled by the darkness-pulse factor so "Darkness Pulsing: 0 %" keeps the
/// lightmap vignette but drops the effect-driven darkening.
pub fn scaled_vignette_darken_amount(
    texel_luma: f32,
    brightness: f32,
    darkness_effect_scale: f32,
) -> f32 {
    vignette_darken_amount(texel_luma, brightness) * level(darkness_effect_scale)
}

/// Resolve the live Darkness-effect pulse alpha directly from
/// [`crate::vanilla_options::VanillaOptions::darkness_effect_scale`].
pub fn darkness_pulse_alpha_for_options(
    darken_world_amount: f32,
    opts: &crate::vanilla_options::VanillaOptions,
) -> f32 {
    darkness_pulse_alpha(darken_world_amount, opts.darkness_effect_scale as f32)
}

/// Resolve the sky/screen lightning flash intensity with
/// [`crate::vanilla_options::VanillaOptions::hide_lightning_flashes`] applied:
/// returns `0.0` when flashes are suppressed for accessibility.
pub fn lightning_flash_alpha(
    flash_intensity: f32,
    opts: &crate::vanilla_options::VanillaOptions,
) -> f32 {
    if opts.hide_lightning_flashes {
        0.0
    } else {
        level(flash_intensity)
    }
}

/// Vanilla 1.21.1 `LoadingOverlay` background color derived from
/// [`crate::vanilla_options::VanillaOptions::dark_mojang_studios_background`]:
/// monochrome black `(0, 0, 0)` when enabled, Mojang Studios red
/// `(239, 50, 61)` (`0xEF323D`) by default.
pub const fn loading_overlay_background_rgb(
    opts: &crate::vanilla_options::VanillaOptions,
) -> (u8, u8, u8) {
    if opts.dark_mojang_studios_background {
        (0, 0, 0)
    } else {
        (239, 50, 61)
    }
}

/// Vanilla `Options.hideSplashTexts`: returns `false` when the title screen
/// splash text should be suppressed for accessibility.
pub const fn should_show_title_splash(opts: &crate::vanilla_options::VanillaOptions) -> bool {
    !opts.hide_splash_texts
}

/// `Gui.renderCameraOverlays`' pumpkin gate: first person, not scoping, and
/// the helmet slot holds `minecraft:carved_pumpkin` (`getArmor(3)` compared
/// against `Blocks.CARVED_PUMPKIN.asItem()` — a jack o'lantern does **not**
/// pass, and neither does third person).
pub fn pumpkin_blur_alpha(helmet_item: Option<&str>, first_person: bool, scoping: bool) -> f32 {
    if !first_person || scoping {
        return 0.0;
    }
    if helmet_item == Some("minecraft:carved_pumpkin") {
        1.0
    } else {
        0.0
    }
}

/// `LivingEntity.getPercentFrozen()`: `ticksFrozen / 140`, clamped. The
/// overlay is only drawn while `getTicksFrozen() > 0`, which this returns
/// as `0.0`.
pub fn powder_snow_outline_alpha(ticks_frozen: i32) -> f32 {
    if ticks_frozen <= 0 {
        return 0.0;
    }
    (ticks_frozen as f32 / TICKS_REQUIRED_TO_FREEZE as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light_input(vignette_target: f32) -> ScreenEffectInput {
        ScreenEffectInput {
            vignette_target,
            ..ScreenEffectInput::default()
        }
    }

    #[test]
    fn vignette_approaches_the_darkness_target_at_one_percent_per_tick() {
        let mut state = ScreenEffectsState::default();
        state.tick(1_000, &light_input(1.0));
        let expected = 1.0 - 0.99f32.powi(1_000);
        assert!(
            (state.vignette_brightness() - expected).abs() < 1e-4,
            "got {} expected {expected}",
            state.vignette_brightness()
        );

        // A lit block targets zero and pulls the value back down.
        state.tick(1_000, &light_input(0.0));
        assert!(state.vignette_brightness() < 0.01);
    }

    #[test]
    fn lightning_style_brightness_flash_does_not_latch_the_vignette() {
        // OVL-5 regression: the old writer took
        // `vignette_alpha.max(thunder_flash)` and never decreased, so one
        // flash pinned a permanent dark vignette. A flash is one dark tick
        // then full brightness again; the value must fall straight back.
        let mut state = ScreenEffectsState::default();
        state.tick(400, &light_input(0.0));
        let dark_before = state.vignette_brightness();
        assert!(dark_before < 0.02);

        state.tick(1, &light_input(1.0));
        let peak = state.vignette_brightness();
        assert!(peak > dark_before, "the flash tick must darken");

        let mut previous = peak;
        let mut samples = 0;
        for _ in 0..400 {
            state.tick(1, &light_input(0.0));
            let now = state.vignette_brightness();
            assert!(
                now <= previous,
                "vignette must be monotone decreasing after the flash"
            );
            previous = now;
            samples += 1;
        }
        assert_eq!(samples, 400);
        assert!(
            state.vignette_brightness() < 0.01,
            "a flash must not leave a latched vignette: {}",
            state.vignette_brightness()
        );
    }

    #[test]
    fn vignette_never_leaves_the_unit_range_on_hostile_input() {
        let mut state = ScreenEffectsState::default();
        state.tick(50, &light_input(f32::NAN));
        assert_eq!(state.vignette_brightness(), 0.0);
        state.tick(50, &light_input(9.0));
        assert!(state.vignette_brightness() <= 1.0);
        state.tick(50, &light_input(-9.0));
        assert!(state.vignette_brightness() >= 0.0);
    }

    #[test]
    fn confusion_ramps_at_one_over_150_and_decays_at_a_twentieth() {
        let input = ScreenEffectInput {
            has_confusion: true,
            confusion_duration_ticks: 200,
            ..ScreenEffectInput::default()
        };
        let mut state = ScreenEffectsState::default();
        state.tick(75, &input);
        assert!((state.spinning_effect_intensity() - 0.5).abs() < 1e-6);
        state.tick(75, &input);
        assert!((state.spinning_effect_intensity() - 1.0).abs() < 1e-6);

        // Effect gone: -0.05/tick, so 20 ticks clear it exactly.
        let mut idle = state;
        idle.tick(19, &ScreenEffectInput::default());
        assert!((idle.spinning_effect_intensity() - 0.05).abs() < 1e-6);
        idle.tick(1, &ScreenEffectInput::default());
        assert_eq!(idle.spinning_effect_intensity(), 0.0);
    }

    #[test]
    fn confusion_ramp_stops_once_the_effect_ends_within_sixty_ticks() {
        let mut state = ScreenEffectsState::default();
        state.tick(
            10,
            &ScreenEffectInput {
                has_confusion: true,
                confusion_duration_ticks: 60,
                ..ScreenEffectInput::default()
            },
        );
        assert_eq!(state.spinning_effect_intensity(), 0.0);

        // An infinite effect (protocol `-1`) is never "ending within".
        state.tick(
            10,
            &ScreenEffectInput {
                has_confusion: true,
                confusion_duration_ticks: -1,
                ..ScreenEffectInput::default()
            },
        );
        assert!(state.spinning_effect_intensity() > 0.0);
    }

    #[test]
    fn the_portal_ramp_fills_within_the_eighty_tick_wait() {
        let mut state = ScreenEffectsState::default();
        state.tick(
            80,
            &ScreenEffectInput {
                in_nether_portal: true,
                ..ScreenEffectInput::default()
            },
        );
        assert!((state.spinning_effect_intensity() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn confusion_and_portal_channels_are_mutually_exclusive() {
        // Vanilla gates the portal overlay on `!hasEffect(CONFUSION)` and the
        // confusion overlay on `hasEffect(CONFUSION)`, so at most one of the
        // two alphas can be non-zero for a given frame.
        for intensity in [0.2f32, 0.5, 1.0] {
            let confusion = confusion_overlay_alpha(intensity, true, 0.0);
            let portal = portal_overlay_alpha(intensity, true);
            assert_eq!(portal, 0.0);
            assert!(confusion > 0.0);

            let confusion_lit = confusion_overlay_alpha(intensity, true, 1.0);
            let portal_lit = portal_overlay_alpha(intensity, false);
            assert_eq!(confusion_lit, 0.0);
            assert!(portal_lit > 0.0);
        }
    }

    #[test]
    fn confusion_alpha_scales_with_one_minus_screen_effect_scale() {
        assert_eq!(confusion_overlay_alpha(1.0, true, 1.0), 0.0);
        assert!((confusion_overlay_alpha(1.0, true, 0.5) - 0.5).abs() < 1e-6);
        assert!((confusion_overlay_alpha(1.0, true, 0.0) - 1.0).abs() < 1e-6);
        assert!((confusion_overlay_alpha(0.4, true, 0.25) - 0.3).abs() < 1e-6);
        // No effect, no overlay regardless of the scale.
        assert_eq!(confusion_overlay_alpha(1.0, false, 0.0), 0.0);
    }

    #[test]
    fn confusion_shape_lerps_the_scale_and_scales_the_green() {
        assert!((confusion_overlay_scale(0.0) - 2.0).abs() < 1e-6);
        assert!((confusion_overlay_scale(1.0) - 1.0).abs() < 1e-6);
        assert!((confusion_overlay_scale(0.5) - 1.5).abs() < 1e-6);
        assert_eq!(confusion_overlay_rgb(0.0), [0.0, 0.0, 0.0]);
        let half = confusion_overlay_rgb(0.5);
        assert!((half[0] - 0.1).abs() < 1e-6);
        assert!((half[1] - 0.2).abs() < 1e-6);
        assert!((half[2] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn portal_alpha_follows_the_quartic_curve_with_a_twenty_percent_floor() {
        // Vanilla `Gui.renderCameraOverlays` gates `renderPortalOverlay` on
        // `intensity > 0.0f`; outside a portal the overlay stays off (`0.0`).
        assert_eq!(portal_overlay_alpha(0.0, false), 0.0);
        // Entry (`intensity > 0`) starts at the 0.2 floor; saturation is 1.0.
        let entry = 0.01f32;
        assert!(
            (portal_overlay_alpha(entry, false)
                - (entry.powi(4) * PORTAL_OVERLAY_ALPHA_SPAN + PORTAL_OVERLAY_ALPHA_MIN))
                .abs()
                < 1e-6
        );
        assert!((portal_overlay_alpha(0.5, false) - (0.0625 * 0.8 + 0.2)).abs() < 1e-6);
        assert!((portal_overlay_alpha(1.0, false) - 1.0).abs() < 1e-6);
        assert!((portal_overlay_alpha(2.0, false) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn vignette_darkening_multiplies_texel_by_brightness() {
        // Full darkness at a white texel removes the pixel entirely.
        assert!((vignette_darken_amount(1.0, 1.0) - 1.0).abs() < 1e-6);
        // A bright block leaves the frame untouched.
        assert_eq!(vignette_darken_amount(1.0, 0.0), 0.0);
        assert!((vignette_darken_amount(0.5, 0.5) - 0.25).abs() < 1e-6);
        assert_eq!(vignette_darken_amount(f32::NAN, 1.0), 0.0);
    }

    #[test]
    fn pumpkin_blur_requires_the_carved_pumpkin_helmet_in_first_person() {
        assert_eq!(
            pumpkin_blur_alpha(Some("minecraft:carved_pumpkin"), true, false),
            1.0
        );
        // A jack o'lantern is a different item and does not pass.
        assert_eq!(
            pumpkin_blur_alpha(Some("minecraft:jack_o_lantern"), true, false),
            0.0
        );
        assert_eq!(
            pumpkin_blur_alpha(Some("minecraft:carved_pumpkin"), false, false),
            0.0
        );
        // Scoping wins the first-person branch.
        assert_eq!(
            pumpkin_blur_alpha(Some("minecraft:carved_pumpkin"), true, true),
            0.0
        );
        assert_eq!(pumpkin_blur_alpha(None, true, false), 0.0);
    }

    #[test]
    fn powder_snow_outline_alpha_is_percent_frozen() {
        assert_eq!(powder_snow_outline_alpha(0), 0.0);
        assert_eq!(powder_snow_outline_alpha(-3), 0.0);
        assert!((powder_snow_outline_alpha(70) - 0.5).abs() < 1e-6);
        assert!((powder_snow_outline_alpha(140) - 1.0).abs() < 1e-6);
        assert!((powder_snow_outline_alpha(400) - 1.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod accessibility_scale_tests {
    use super::*;

    #[test]
    fn screen_effect_scale_gates_the_confusion_overlay() {
        // `GameRenderer.render`: `intensity * (1 - screenEffectScale)`, and
        // 100 % (the default) draws no overlay at all.
        assert_eq!(
            confusion_overlay_alpha(1.0, true, SCREEN_EFFECT_SCALE_DEFAULT),
            0.0
        );
        assert_eq!(confusion_overlay_alpha(1.0, true, 0.0), 1.0);
        assert_eq!(confusion_overlay_alpha(1.0, true, 0.75), 0.25);
        // No confusion effect, no intensity, or hostile input => nothing.
        assert_eq!(confusion_overlay_alpha(1.0, false, 0.0), 0.0);
        assert_eq!(confusion_overlay_alpha(0.0, true, 0.0), 0.0);
        assert_eq!(confusion_overlay_alpha(f32::NAN, true, 0.0), 0.0);
        assert_eq!(confusion_overlay_alpha(1.0, true, f32::NAN), 0.0);
    }

    #[test]
    fn darkness_effect_scale_scales_the_pulse_and_the_vignette() {
        // `Mth.lerp(...) * options.darknessEffectScale().get()`.
        assert_eq!(
            darkness_pulse_alpha(1.0, DARKNESS_EFFECT_SCALE_DEFAULT),
            1.0
        );
        assert_eq!(darkness_pulse_alpha(1.0, 0.0), 0.0);
        assert_eq!(darkness_pulse_alpha(1.0, 0.5), 0.5);
        assert_eq!(darkness_pulse_alpha(0.4, 0.5), 0.2);
        assert_eq!(darkness_pulse_alpha(f32::NAN, 0.5), 0.0);

        // The lightmap vignette keeps its shape and only loses the
        // effect-driven factor.
        let full = vignette_darken_amount(0.8, 0.5);
        assert_eq!(scaled_vignette_darken_amount(0.8, 0.5, 1.0), full);
        assert_eq!(scaled_vignette_darken_amount(0.8, 0.5, 0.0), 0.0);
        assert_eq!(scaled_vignette_darken_amount(0.8, 0.5, 0.5), full * 0.5);
    }

    #[test]
    fn totem_activation_ticks_and_curve_follow_game_renderer() {
        let mut state = ScreenEffectsState::default();
        assert_eq!(state.totem_activation_ticks(), 0);
        assert!(state.totem_activation_alpha_and_scale(0.0).is_none());

        state.display_item_activation();
        assert_eq!(state.totem_activation_ticks(), TOTEM_ACTIVATION_TICKS);
        let start = state.totem_activation_alpha_and_scale(0.0);
        assert_eq!(start, Some((1.0, 50.0)));

        let input = ScreenEffectInput::default();
        state.tick(20, &input);
        assert_eq!(state.totem_activation_ticks(), 20);
        let mid = state.totem_activation_alpha_and_scale(0.0);
        assert!(mid.is_some());
        if let Some((alpha, scale)) = mid {
            assert!((alpha - 0.5).abs() < 1e-6);
            assert!(scale > 50.0 && scale <= 225.0);
        }

        state.tick(20, &input);
        assert_eq!(state.totem_activation_ticks(), 0);
        assert!(state.totem_activation_alpha_and_scale(0.0).is_none());
    }
}
