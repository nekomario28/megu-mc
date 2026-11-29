// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 enchantment-glint texturing.
//!
//! Every glint consumer — the item quads, the armor mesh, the held-item pass —
//! shares one texture-matrix rule and one blend rule, so they live here instead
//! of being re-derived per renderer:
//!
//! * `RenderStateShard.setupGlintTexturing(float scale)`:
//!   `ms = (long)(Util.getMillis() * Options.glintSpeed * 8.0)`,
//!   `f = ms % 110000 / 110000f`, `f1 = ms % 30000 / 30000f`, then the texture
//!   matrix `T(-f, f1) · Rz(0.17453292f) · S(scale)`.
//! * `GLINT_TEXTURING` uses `scale = 8.0` (items) and `ENTITY_GLINT_TEXTURING`
//!   `scale = 0.16` (entities and armor).
//! * The glint blend is `BLEND_FUNC_SEPARATE(SRC_COLOR, ONE, ZERO, ONE)` with
//!   `GlintAlpha = Options.glintStrength` in the fragment fade, so the
//!   destination receives `(tex · fade)² + dst`: the glint adds its own colour
//!   squared and never replaces the surface under it.
//!
//! Both glint textures are `TextureStateShard(loc, blur = true, mipmap =
//! false)`, i.e. linear magnification with no mip chain.
//!
//! # Colour space
//!
//! Vanilla 1.21.1 has **no sRGB pipeline**: the framebuffer holds plain gamma
//! bytes, `rendertype_*glint*.fsh` samples the raw bytes (`texel_srgb`) and
//! emits `texel_srgb · fade`, and `GLINT_TRANSPARENCY`'s `SRC_COLOR, ONE` adds
//! the *square of that emission* to the display value. The composite is
//! therefore
//!
//! ```text
//! display' = clamp(display + (texel_srgb · fade)², 0, 1)
//! ```
//!
//! and the whole addition happens in display space.
//!
//! Megu renders into `Rgba8UnormSrgb`, where the hardware decodes a sampled
//! texel to linear light and re-encodes the blended result on write. Two things
//! follow, and this module owns both of them so no renderer re-derives them:
//!
//! * The glint sheet must be uploaded as **raw gamma bytes** (`Rgba8Unorm`,
//!   not `Rgba8UnormSrgb`). An sRGB upload decodes the texel once in hardware,
//!   and `SRC_COLOR, ONE` then squares it — `texel_srgb^4.4 · fade²` for the
//!   real purple mid-tones, i.e. an almost black glint.
//! * The addition has to be re-expressed in linear light. [`glint_additive`]
//!   is that term: the sRGB-linear decode of the display-space lift. It is
//!   exact on a black surface; over a lit one an *additive* lane cannot reach
//!   vanilla's bytes, because the linear value a display-space lift needs
//!   depends on the destination (`srgb_to_linear(d + g) - srgb_to_linear(d)`)
//!   and a fragment stage here cannot read the destination. [`glint_composite`]
//!   is the exact form for the passes that *do* hold the base colour inline
//!   (the first-person hand), where parity is byte-exact.

/// `GLINT_TEXTURING` scale — `RenderStateShard.a(8.0f)`.
pub const GLINT_ITEM_SCALE: f32 = 8.0;

/// `ENTITY_GLINT_TEXTURING` scale — `RenderStateShard.a(0.16f)`, shared by
/// `entityGlint`, `entityGlintDirect` and `armorEntityGlint`.
pub const GLINT_ENTITY_SCALE: f32 = 0.16;

/// The `Rz` roll baked into the glint texture matrix, in radians
/// (`0.17453292f` = 10°).
pub const GLINT_ROLL_RADIANS: f32 = 0.17453292;

/// `ms % 110000` — the U scroll period of the texture matrix.
pub const GLINT_U_PERIOD_MILLIS: u64 = 110_000;

/// `ms % 30000` — the V scroll period of the texture matrix.
pub const GLINT_V_PERIOD_MILLIS: u64 = 30_000;

/// `rendertype_glint.fsh` discards fragments whose sampled alpha is below this.
pub const GLINT_DISCARD_ALPHA: f32 = 0.1;

/// `Options.glintSpeed` shipped default (`OptionInstance<Double>`, 0.5).
pub const DEFAULT_GLINT_SPEED: f32 = 0.5;

/// `Options.glintStrength` shipped default (`OptionInstance<Double>`, 0.75).
pub const DEFAULT_GLINT_STRENGTH: f32 = 0.75;

/// Which `RenderStateShard` texturing shard a glint pass runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlintVariant {
    /// `RenderType.glint()` / `glintTranslucent()` — item quads.
    Item,
    /// `RenderType.entityGlint()` / `entityGlintDirect()` — entity item quads.
    Entity,
    /// `RenderType.armorEntityGlint()` — worn armor and elytra. Same scale as
    /// [`Self::Entity`] plus `VIEW_OFFSET_Z_LAYERING`.
    Armor,
}

impl GlintVariant {
    /// The texturing scale this variant's shard binds.
    pub const fn scale(self) -> f32 {
        match self {
            Self::Item => GLINT_ITEM_SCALE,
            Self::Entity | Self::Armor => GLINT_ENTITY_SCALE,
        }
    }

    /// Whether the pass writes the `ITEM_ENTITY_TARGET` output (Fabulous only).
    pub const fn writes_item_entity_target(self) -> bool {
        matches!(self, Self::Entity)
    }
}

/// The `(-f, f1)` translation `setupGlintTexturing` puts on the texture matrix.
///
/// `millis` is `Util.getMillis()`; `speed` is `Options.glintSpeed`. Vanilla
/// truncates the scaled clock to `long` before taking the remainders, which is
/// why this multiplies in `f64` and truncates rather than scaling `u64`s.
pub fn glint_scroll(millis: u64, speed: f32) -> [f32; 2] {
    let speed = if speed.is_finite() {
        f64::from(speed.max(0.0))
    } else {
        0.0
    };
    let scaled = (millis as f64 * speed * 8.0).trunc();
    let scaled = if scaled.is_finite() && scaled >= 0.0 {
        scaled as u64
    } else {
        0
    };
    [
        (scaled % GLINT_U_PERIOD_MILLIS) as f32 / GLINT_U_PERIOD_MILLIS as f32,
        (scaled % GLINT_V_PERIOD_MILLIS) as f32 / GLINT_V_PERIOD_MILLIS as f32,
    ]
}

/// UV after the glint texture matrix: `Rz(10°) · S(scale) · uv + (-f, f1)`.
///
/// JOML's `translation(..).rotateZ(..).scale(..)` multiplies on the right, so
/// the scale applies first, then the roll, then the translation.
pub fn glint_uv(uv: [f32; 2], scroll: [f32; 2], scale: f32) -> [f32; 2] {
    let (sin, cos) = GLINT_ROLL_RADIANS.sin_cos();
    let x = uv[0] * scale;
    let y = uv[1] * scale;
    [x * cos - y * sin - scroll[0], x * sin + y * cos + scroll[1]]
}

/// `GlintAlpha` for one pass: `fade = linear_fog_fade · Options.glintStrength`.
pub fn glint_fade(strength: f32, fog_fade: f32) -> f32 {
    let clamp = |value: f32| {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    clamp(strength) * clamp(fog_fade)
}

/// `Options.glintSpeed` as a pass stores it: negative clamps to zero and a
/// non-finite value falls back to [`DEFAULT_GLINT_SPEED`], because the vanilla
/// slider (`OptionInstance<Double>`, range `0..1`) can never produce one.
pub fn glint_speed_or_default(speed: f32) -> f32 {
    if speed.is_finite() {
        speed.max(0.0)
    } else {
        DEFAULT_GLINT_SPEED
    }
}

/// `Options.glintStrength` as a pass stores it: clamped into `[0, 1]`, with a
/// non-finite value falling back to [`DEFAULT_GLINT_STRENGTH`].
pub fn glint_strength_or_default(strength: f32) -> f32 {
    if strength.is_finite() {
        strength.clamp(0.0, 1.0)
    } else {
        DEFAULT_GLINT_STRENGTH
    }
}

/// `srgb_to_linear_rgb`'s per-channel transfer, the CPU mirror of the WGSL
/// helper every Megu shader that consumes sRGB bytes prepends.
pub fn srgb_to_linear(channel: f32) -> f32 {
    let channel = if channel.is_finite() {
        channel.max(0.0)
    } else {
        0.0
    };
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// `linear_to_srgb_rgb`'s per-channel transfer — the encode half of the pair.
pub fn linear_to_srgb(channel: f32) -> f32 {
    let channel = if channel.is_finite() {
        channel.max(0.0)
    } else {
        0.0
    };
    if channel <= 0.003_130_8 {
        channel * 12.92
    } else {
        1.055 * channel.powf(1.0 / 2.4) - 0.055
    }
}

/// One glint texel's **display-space** lift: `(texel_srgb · fade)²`.
///
/// This is what vanilla's `SRC_COLOR, ONE` blend adds to the framebuffer
/// bytes, so it is the parity target every glint consumer aims at. It takes
/// the raw gamma bytes of the sheet (`texel_srgb`, e.g. `128 / 255`), never an
/// sRGB-decoded value.
pub fn glint_display_lift(texel_srgb: [f32; 3], fade: f32) -> [f32; 3] {
    let fade = if fade.is_finite() { fade } else { 0.0 };
    texel_srgb.map(|channel| {
        let emitted = channel * fade;
        emitted * emitted
    })
}

/// The **linear-light** term an `Rgba8UnormSrgb` attachment receives for one
/// glint texel: the sRGB-linear decode of [`glint_display_lift`].
///
/// Blending on an sRGB target happens in linear light, so this is the addition
/// that re-encodes to vanilla's display-space lift. It is exact when the
/// surface under the glint is black and conservative (never brighter than
/// vanilla) over a lit one — see the module docs for why an additive lane
/// cannot do better without reading the destination.
pub fn glint_additive(texel_srgb: [f32; 3], fade: f32) -> [f32; 3] {
    glint_display_lift(texel_srgb, fade).map(srgb_to_linear)
}

/// What the additive lane must emit, so that `SRC_COLOR, ONE` — which squares
/// the source before adding — lands on [`glint_additive`].
///
/// `emitted² = glint_additive(..)`, hence the square root. Alpha is not part of
/// the emission: `GLINT_TRANSPARENCY`'s alpha factors are `ZERO, ONE`, so the
/// destination alpha is never touched.
pub fn glint_emitted(texel_srgb: [f32; 3], fade: f32) -> [f32; 3] {
    glint_additive(texel_srgb, fade).map(f32::sqrt)
}

/// Vanilla's composite in display space: `clamp(base_srgb + lift, 0, 1)`.
///
/// This is the byte-exact parity target for a pass that holds the surface
/// colour inline, e.g. the first-person hand.
pub fn glint_composite(base_srgb: [f32; 3], texel_srgb: [f32; 3], fade: f32) -> [f32; 3] {
    let lift = glint_display_lift(texel_srgb, fade);
    std::array::from_fn(|channel| (base_srgb[channel] + lift[channel]).clamp(0.0, 1.0))
}

/// [`glint_composite`] for a caller whose surface colour is already linear,
/// which is what a shader bound to an `Rgba8UnormSrgb` target holds: compose in
/// display space, then hand the hardware's sRGB encoder its linear argument.
pub fn glint_composite_linear(base_linear: [f32; 3], texel_srgb: [f32; 3], fade: f32) -> [f32; 3] {
    let base_srgb = base_linear.map(linear_to_srgb);
    glint_composite(base_srgb, texel_srgb, fade).map(srgb_to_linear)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One wall-clock second at the shipped speed advances the matrix by
    /// `glintSpeed · 8` scaled milliseconds, so the U phase repeats after
    /// `110000 / (0.5 · 8) = 27500` ms and the V phase after `7500` ms.
    #[test]
    fn the_scroll_periods_match_the_vanilla_matrix() {
        let speed = DEFAULT_GLINT_SPEED;
        let u_period = (GLINT_U_PERIOD_MILLIS as f32 / (speed * 8.0)) as u64;
        let v_period = (GLINT_V_PERIOD_MILLIS as f32 / (speed * 8.0)) as u64;
        assert_eq!(u_period, 27_500);
        assert_eq!(v_period, 7_500);
        assert_eq!(glint_scroll(0, speed), [0.0, 0.0]);
        let phase = glint_scroll(1_234, speed);
        assert_eq!(glint_scroll(1_234 + u_period, speed)[0], phase[0]);
        assert_eq!(glint_scroll(1_234 + v_period, speed)[1], phase[1]);
        // U and V advance in opposite directions: U is translated by `-f` and
        // V by `+f1`.
        let u = glint_uv([0.0, 0.0], glint_scroll(1_000, speed), GLINT_ITEM_SCALE);
        let v_advance = glint_scroll(1_000, speed)[1];
        assert!(u[0] <= 0.0);
        assert!((u[1] - v_advance).abs() < 1e-6);
    }

    /// GL-1: the texturing shards bind `8.0` for items and `0.16` for
    /// entities/armor — the opposite of what IR-8's prose says.
    #[test]
    fn the_item_and_entity_scales_do_not_swap() {
        assert_eq!(GlintVariant::Item.scale(), 8.0);
        assert_eq!(GlintVariant::Entity.scale(), 0.16);
        assert_eq!(GlintVariant::Armor.scale(), 0.16);
        assert_eq!(GLINT_ENTITY_SCALE, 0.16);
        assert!(!GlintVariant::Item.writes_item_entity_target());
        assert!(GlintVariant::Entity.writes_item_entity_target());
        assert!(!GlintVariant::Armor.writes_item_entity_target());
    }

    /// The matrix scales, then rolls by 10°, then translates.
    #[test]
    fn the_texture_matrix_scales_rolls_then_translates() {
        let scale = glint_uv([1.0, 0.0], [0.0, 0.0], GLINT_ITEM_SCALE);
        // (1, 0) * 8 = (8, 0); Rz(10°) = (8·cos10°, 8·sin10°).
        assert!((scale[0] - 8.0 * GLINT_ROLL_RADIANS.cos()).abs() < 1e-5);
        assert!((scale[1] - 8.0 * GLINT_ROLL_RADIANS.sin()).abs() < 1e-5);
        let translated = glint_uv([0.0, 0.0], [0.5, 0.25], GLINT_ITEM_SCALE);
        assert!((translated[0] + 0.5).abs() < 1e-6);
        assert!((translated[1] - 0.25).abs() < 1e-6);
    }

    /// GL-2: the blend squares the emitted `texel · fade`, so at full fade a
    /// 50 %-grey texel lifts the display value by 0.25 and at half fade by
    /// `(0.5 · 0.5)²`.
    #[test]
    fn the_glint_blend_adds_its_own_colour_squared() {
        assert_eq!(glint_display_lift([0.5, 1.0, 0.0], 1.0), [0.25, 1.0, 0.0]);
        assert_eq!(
            glint_display_lift([0.5, 1.0, 0.0], 0.5),
            [0.0625, 0.25, 0.0]
        );
        assert_eq!(glint_fade(DEFAULT_GLINT_STRENGTH, 1.0), 0.75);
        assert_eq!(glint_fade(0.0, 1.0), 0.0);
        assert_eq!(glint_fade(f32::NAN, 1.0), 0.0);
        assert_eq!(GLINT_DISCARD_ALPHA, 0.1);
    }

    /// The two transfer functions are inverses of each other over the whole
    /// byte range, so a display-space lift survives the round trip an
    /// `Rgba8UnormSrgb` attachment performs.
    #[test]
    fn the_srgb_transfer_pair_round_trips() {
        for byte in 0..=255u32 {
            let channel = byte as f32 / 255.0;
            let linear = srgb_to_linear(channel);
            assert!((linear_to_srgb(linear) - channel).abs() < 3e-6);
        }
        assert!((srgb_to_linear(0.5) - 0.214_041_14).abs() < 1e-6);
        assert!((linear_to_srgb(0.214_041_14) - 0.5).abs() < 1e-5);
        // Degenerate input never poisons a uniform or a pixel.
        assert_eq!(srgb_to_linear(f32::NAN), 0.0);
        assert_eq!(srgb_to_linear(-1.0), 0.0);
        assert_eq!(linear_to_srgb(f32::NAN), 0.0);
    }

    /// The real `misc/enchanted_glint_*` sheets are mid-tone purple, so the
    /// texels that matter sit where an sRGB decode costs the most. Vanilla adds
    /// `(texel · fade)²` to the display byte; the additive lane must receive the
    /// sRGB-linear decode of exactly that, and emit its square root — never the
    /// sRGB-decoded-then-squared `texel^4.4` the sRGB upload used to produce.
    #[test]
    fn the_additive_term_is_the_srgb_decode_of_the_display_lift() {
        // A real mid-tone texel: `(128, 64, 192)` out of 255.
        let texel = [128.0 / 255.0, 64.0 / 255.0, 192.0 / 255.0];
        let fade = 0.75;
        let lift = glint_display_lift(texel, fade);
        assert!((lift[0] - 0.141_730).abs() < 1e-5);
        assert!((lift[1] - 0.035_433).abs() < 1e-5);
        assert!((lift[2] - 0.318_893).abs() < 1e-5);

        let additive = glint_additive(texel, fade);
        let decoded = lift.map(srgb_to_linear);
        for channel in 0..3 {
            assert!((additive[channel] - decoded[channel]).abs() < 1e-9);
            // The emitted term squares back onto the addition under
            // `SRC_COLOR, ONE`.
            let emitted = glint_emitted(texel, fade)[channel];
            assert!((emitted * emitted - additive[channel]).abs() < 1e-6);
        }

        // The pre-fix math double-decoded the texel: upload it sRGB, let the
        // hardware decode, then square the decoded value inside the blend.
        let double_darkened: [f32; 3] = std::array::from_fn(|channel| {
            let decoded = srgb_to_linear(texel[channel]);
            let emitted = decoded * fade;
            emitted * emitted
        });
        assert!(
            double_darkened[2] > additive[2] * 1.5,
            "the double-decoded blue term {double_darkened:?} is not the same \
             number as the display-lift decode {additive:?}"
        );
        // On a black surface the lane is byte-exact vanilla: the target
        // re-encodes the addition back into the display lift.
        for channel in 0..3 {
            let byte = linear_to_srgb(additive[channel]) * 255.0;
            let vanilla = lift[channel] * 255.0;
            assert!(
                (byte - vanilla).abs() < 0.01,
                "channel {channel}: lane byte {byte} must equal vanilla {vanilla}"
            );
        }
    }

    /// The inline path — the first-person hand — composes in display space and
    /// re-encodes, so it is byte-exact vanilla on *any* surface, dark or lit.
    #[test]
    fn the_inline_composite_matches_vanilla_on_any_surface() {
        let texel = [128.0 / 255.0, 64.0 / 255.0, 192.0 / 255.0];
        let fade = 0.75;
        for base_byte in [0u32, 32, 77, 128, 200, 255] {
            let base_srgb = base_byte as f32 / 255.0;
            let base = [base_srgb; 3];
            let composite = glint_composite(base, texel, fade);
            let vanilla = base_byte as f32 / 255.0 + glint_display_lift(texel, fade)[0];
            assert!(
                (composite[0] - vanilla.min(1.0)).abs() < 1e-6,
                "base {base_byte}: composite {composite:?} must equal vanilla display bytes"
            );
            // The shader hands the encoder the linear argument of exactly
            // those bytes.
            let from_linear = glint_composite_linear(base.map(srgb_to_linear), texel, fade);
            let expected = glint_composite(base, texel, fade);
            for channel in 0..3 {
                let byte = linear_to_srgb(from_linear[channel]) * 255.0;
                assert!((byte - expected[channel] * 255.0).abs() < 1e-4);
            }
        }
        // The lift saturates instead of overflowing a display value.
        assert_eq!(glint_composite([0.9; 3], [1.0; 3], 1.0), [1.0; 3]);
    }

    /// The two options sanitize the way the passes store them: the slider's
    /// range, and the shipped default for a value the slider cannot produce.
    #[test]
    fn the_glint_options_sanitize_to_the_slider_range() {
        assert_eq!(glint_speed_or_default(0.25), 0.25);
        assert_eq!(glint_speed_or_default(-1.0), 0.0);
        assert_eq!(glint_speed_or_default(f32::NAN), DEFAULT_GLINT_SPEED);
        assert_eq!(glint_strength_or_default(0.4), 0.4);
        assert_eq!(glint_strength_or_default(2.0), 1.0);
        assert_eq!(glint_strength_or_default(-0.5), 0.0);
        assert_eq!(
            glint_strength_or_default(f32::INFINITY),
            DEFAULT_GLINT_STRENGTH
        );
    }
}
