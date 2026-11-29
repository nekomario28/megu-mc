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
//!   destination receives `tex² · fade + dst`: the glint adds its own colour
//!   squared and never replaces the surface under it.
//!
//! Both glint textures are `TextureStateShard(loc, blur = true, mipmap =
//! false)`, i.e. linear magnification with no mip chain.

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

/// One glint texel's contribution under the squared-additive blend. The
/// fragment shader emits `texel · fade` and `SRC_COLOR, ONE` in
/// `GLINT_TRANSPARENCY` multiplies the contribution by the source colour
/// itself, so the addition is the whole output squared: `(texel · fade)²`.
pub fn glint_additive(texel_rgb: [f32; 3], fade: f32) -> [f32; 3] {
    let fade = if fade.is_finite() { fade } else { 0.0 };
    texel_rgb.map(|channel| {
        let emitted = channel * fade;
        emitted * emitted
    })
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
    /// 50 %-grey texel contributes 0.25 and at half fade `(0.5 · 0.5)²`.
    #[test]
    fn the_glint_blend_adds_its_own_colour_squared() {
        assert_eq!(glint_additive([0.5, 1.0, 0.0], 1.0), [0.25, 1.0, 0.0]);
        assert_eq!(glint_additive([0.5, 1.0, 0.0], 0.5), [0.0625, 0.25, 0.0]);
        assert_eq!(glint_fade(DEFAULT_GLINT_STRENGTH, 1.0), 0.75);
        assert_eq!(glint_fade(0.0, 1.0), 0.0);
        assert_eq!(glint_fade(f32::NAN, 1.0), 0.0);
        assert_eq!(GLINT_DISCARD_ALPHA, 0.1);
    }
}
