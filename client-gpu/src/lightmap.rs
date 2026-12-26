// SPDX-License-Identifier: LGPL-3.0-or-later
//! Vanilla 1.21.1 light map: the `LightTexture` 16×16 RGBA table and the
//! `l / (4 - 3l)` brightness curve every lit surface samples.
//!
//! This module is the single authority for light-response math in the
//! renderer. Terrain vertex shading, the entity/block-entity fallback tint
//! and the uploaded light map all derive from the pure functions here, so a
//! change to the ramp cannot drift between them.
//!
//! * [`light_curve`] — the ramp `l / (4 - 3l)` for `l = level / 15`.
//! * [`get_brightness`] — that ramp blended toward `1.0` by the dimension's
//!   ambient light (Overworld `0.0`, Nether `0.1`, End `0.0` — the End's
//!   brightness is `forceBrightLightmap`, not an ambient floor).
//! * [`gamma_curve`] — `c(x) = 1 - (1 - x)^4`, the shoulder the gamma
//!   setting lerps against.
//! * [`LightTexture`] — the 16×16 table: `x` is block light, `y` is sky
//!   light, and each texel carries Vanilla's per-channel *block* ramp (the
//!   torch-orange one) plus the sky light tinted by `getSkyDarken`. The bytes
//!   are linear light: the table is sampled through an `Rgba8Unorm` texture
//!   and multiplied against a linear sRGB-decoded atlas, so [`lightmap_rgba`]
//!   is where vanilla's gamma byte stops being a gamma byte.
//! * [`night_vision_scale`], [`darkness_pulse`], [`block_flicker_step`] —
//!   the live status-effect and torch-flicker lanes that feed the table's
//!   parameters.
//!
//! Everything is pure and deterministic; [`LightTextureParams`] is the whole
//! key, so an unchanged parameter set rebuilds nothing.

use megu_client_mesh::color::srgb_to_linear;

/// Edge length of the light map texture (16 block × 16 sky levels).
pub const LIGHT_TEXTURE_LEN: usize = 16;

/// `DimensionType.ambientLight()` — Overworld (no floor).
pub const OVERWORLD_AMBIENT_LIGHT: f32 = 0.0;
/// `DimensionType.ambientLight()` — Nether floor.
pub const NETHER_AMBIENT_LIGHT: f32 = 0.1;
/// `DimensionType.ambientLight()` — The End floor.
///
/// `data/minecraft/dimension_type/the_end.json` declares `ambient_light: 0.0`
/// (the pinned client and server jars agree), so the End has **no** ambient
/// floor: its brightness comes entirely from `forceBrightLightmap` below
/// ([`END_CONSTANT_AMBIENT_TINT`] / [`END_CONSTANT_AMBIENT_BLEND`]). The
/// retired `0.25` floor made every unlit End texel a quarter-bright instead of
/// black, which is a whole-dimension brightness lift `LightTexture`'s
/// `Mth.lerp(ambient, curve, 1.0)` never applied.
pub const END_AMBIENT_LIGHT: f32 = 0.0;

/// Per-channel tint a constant-ambient dimension (The End) lerps its whole
/// light map toward.
pub const END_CONSTANT_AMBIENT_TINT: [f32; 3] = [0.99, 1.12, 1.0];
/// Blend weight of [`END_CONSTANT_AMBIENT_TINT`] — the `0.25` in Vanilla's
/// `lerp(vec3(0.99, 1.12, 1.0), 0.25)`.
pub const END_CONSTANT_AMBIENT_BLEND: f32 = 0.25;

/// Grey every texel is pulled toward, and by how much (`0.75` at `0.04`):
/// keeps absolute darkness from collapsing to true black.
const LIGHTMAP_GREY: [f32; 3] = [0.75; 3];
const LIGHTMAP_GREY_BLEND: f32 = 0.04;

/// Vanilla's `getDarkenWorldAmount` tint: warm-dim the whole map.
const DARKEN_WORLD_TINT: [f32; 3] = [0.7, 0.6, 0.6];

/// `l / (4 - 3l)` on the normalized level `l`: `0.5` maps to `0.2`, not the
/// `0.25` the retired `l / (3 - 2l)` ramp produced.
pub fn light_curve(level: f32) -> f32 {
    let l = if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    };
    l / (4.0 - 3.0 * l)
}

/// `LightTexture.getBrightness(ambientLight, lightLevel)`: the [`light_curve`]
/// ramp blended toward `1.0` by the dimension's ambient light, so a Nether or
/// End texel never falls below that floor.
pub fn get_brightness(ambient_light: f32, light_level: u8) -> f32 {
    let ambient = if ambient_light.is_finite() {
        ambient_light.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let curve = light_curve(f32::from(light_level.min(15)) / 15.0);
    // Vanilla's `Mth.lerp(ambient, curve, 1.0)` — delta first — is
    // `curve + ambient * (1 - curve)`.
    curve + ambient * (1.0 - curve)
}

/// `c(x) = 1 - (1 - x)^4`: the gamma shoulder, steep at the dark end and
/// flat near white.
pub fn gamma_curve(value: f32) -> f32 {
    let x = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let inverse = 1.0 - x;
    1.0 - inverse * inverse * inverse * inverse
}

/// `ClientLevel.getSkyDarken`: `1.0` at noon, `0.2` at midnight, scaled down
/// by rain and thunder. Vanilla's name is historical — this is the sky
/// *brightness* every light map texel is scaled by.
///
/// The clock is **not** the raw `-0.25` day phase: `ClientLevel.getSkyDarken`
/// (`fzf.g(F)` bytecode 0..79) starts from `LevelTimeAccess.getTimeOfDay`,
/// which 1.21.1 delegates to `DimensionType.timeOfDay(long)` (`dwy.a(J)F`) —
/// the raw phase averaged with `0.5 - cos(phase * π) / 2`, because the sun's
/// angular speed is not constant. Skipping that easing leaves the four
/// cardinal ticks right and the dawn/dusk shoulders wrong by up to `0.34`
/// (tick 116 reads `0.41` instead of `0.75`, tick 0 `0.36` instead of `0.70`).
/// `megu_kernel::vanilla_time_of_day` is the same port, so the day curve has
/// exactly one owner.
pub fn vanilla_sky_darken(world_time_ticks: u64, rain_level: f32, thunder_level: f32) -> f32 {
    // `DimensionType.timeOfDay` reads `dayTime` only (1.21.1 ignores the
    // partial tick), and it is periodic in 24000, so reduce first: the clock
    // can run forever without losing mantissa bits to the conversion.
    let time_of_day = megu_kernel::vanilla_time_of_day((world_time_ticks % 24_000) as i64);
    // `1 - clamp(cos(tod * τ) * 2 + 0.2, 0, 1)`, then `1 - that`: the pair of
    // complements is `clamp(cos(tod * τ) * 2 + 0.2, 0, 1)` in the end.
    let mut brightness = 1.0 - ((time_of_day * std::f32::consts::TAU).cos() * 2.0 + 0.2);
    brightness = brightness.clamp(0.0, 1.0);
    brightness = 1.0 - brightness;
    let rain = level(rain_level);
    let thunder = level(thunder_level);
    brightness *= 1.0 - rain * 5.0 / 16.0;
    brightness *= 1.0 - thunder * 5.0 / 16.0;
    brightness * 0.8 + 0.2
}

/// `GameRenderer.getNightVisionScale(player, partialTicks)` — `1.0` until the
/// effect is within its last 200 ticks, then a `0.7 + 0.3 sin` fade so the
/// world does not snap back to full dark. `duration_ticks < 0` is the
/// protocol's infinite sentinel and never fades.
pub fn night_vision_scale(duration_ticks: i32, partial_ticks: f32) -> f32 {
    if !(0..=200).contains(&duration_ticks) {
        return 1.0;
    }
    let partial = if partial_ticks.is_finite() {
        partial_ticks
    } else {
        0.0
    };
    let remaining = duration_ticks as f32 - partial;
    0.7 + 0.3 * (remaining * std::f32::consts::PI * 0.2).sin()
}

/// `calculateDarknessScale`'s cosine gate: `max(0, cos((tickCount -
/// partialTicks) * π * 0.025))`. The cosine's period is exactly 80 ticks, so
/// the phase reduces modulo that before the float conversion and stays exact
/// however long the session runs.
pub fn darkness_pulse(tick_count: u64, partial_ticks: f32) -> f32 {
    const PULSE_PERIOD_TICKS: u64 = 80;
    let partial = if partial_ticks.is_finite() {
        partial_ticks.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let phase = (tick_count % PULSE_PERIOD_TICKS) as f32 - partial;
    (phase * std::f32::consts::PI * 0.025).cos().max(0.0)
}

/// One client tick of `LightTexture.blockLightRedFlicker`:
/// `(f + (rand - rand) * rand * rand * 0.1) * 0.9`. Vanilla draws the four
/// samples from `Math.random`; this derives them from the tick number so the
/// flicker is a pure function of the clock and reproducible in tests.
pub fn block_flicker_step(flicker: f32, tick: u64) -> f32 {
    let current = if flicker.is_finite() { flicker } else { 0.0 };
    let [a, b, c, d] = flicker_samples(tick);
    (current + (a - b) * c * d * 0.1) * 0.9
}

/// Four `0.0..1.0` samples for one tick — a splitmix64 stream keyed on the
/// tick, standing in for the four `Math.random()` calls in vanilla's tick.
fn flicker_samples(tick: u64) -> [f32; 4] {
    let mut out = [0.0; 4];
    for (index, slot) in out.iter_mut().enumerate() {
        let mut z = tick
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add((index as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03));
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        // 24 high bits keep every value exactly representable in `f32`.
        *slot = (z >> 40) as f32 / 16_777_216.0;
    }
    out
}

/// `DimensionType.ambientLight()` for a renderer dimension kind
/// (`0` Overworld, `1` Nether, `2` End) — unknown ids read as Overworld.
pub fn dimension_ambient_light(dimension_kind: u8) -> f32 {
    match dimension_kind {
        1 => NETHER_AMBIENT_LIGHT,
        2 => END_AMBIENT_LIGHT,
        _ => OVERWORLD_AMBIENT_LIGHT,
    }
}

/// `DimensionType.forceBrightLightmap()` — the End only. This is the flag
/// `LightTexture.updateLightTexture` gates the bright light map on, so it
/// belongs to the light map and to nothing else.
pub fn dimension_force_bright_lightmap(dimension_kind: u8) -> bool {
    dimension_kind == 2
}

/// `DimensionType.hasConstantAmbientLight()` — the Nether only
/// (`NetherEffects`). This is the flag `ClientLevel.getShade` flattens the
/// DOWN and UP face shade with; it is *not* the light map's brightening
/// gate, which is [`dimension_force_bright_lightmap`].
pub fn dimension_constant_ambient_light(dimension_kind: u8) -> bool {
    dimension_kind == 1
}

fn level(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

fn lerp3(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp(from[0], to[0], t),
        lerp(from[1], to[1], t),
        lerp(from[2], to[2], t),
    ]
}

fn clamp3(rgb: [f32; 3]) -> [f32; 3] {
    [
        level(rgb[0]),
        level(rgb[1]),
        level(rgb[2]),
    ]
}

/// Everything one light map build depends on. Two equal parameter sets
/// produce byte-identical tables, so the renderer can rebuild only when this
/// key changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightTextureParams {
    /// `ClientLevel.getSkyDarken` — see [`vanilla_sky_darken`] (`1.0` noon,
    /// `0.2` midnight).
    pub sky_darken: f32,
    /// `ClientLevel.getSkyFlashTime() > 0` — a lightning flash forces full
    /// sky brightness.
    pub sky_flash: bool,
    /// `LightTexture.blockLightRedFlicker` — the torch-flicker accumulator,
    /// normally `-0.1..=0.1` around zero.
    pub block_flicker: f32,
    /// The gamma setting in Vanilla's `0.0..=1.0` range (`0.5` default):
    /// weights the [`gamma_curve`] shoulder.
    pub gamma: f32,
    /// Night Vision scale (`0.0..=1.0`, conduit power folds in here too).
    pub night_vision_factor: f32,
    /// Vanilla's `f6 = getDarknessGamma(partial) * darknessEffectScale`.
    /// Drives the shade and the not-gamma lerp weight; `0.0` = no effect.
    pub darkness_factor: f32,
    /// `Options.darknessEffectScale` (`0.0..=1.0`, default `1.0`). Vanilla
    /// applies it to `f6` and *again* to `calculateDarknessScale`, so `f7`
    /// carries it squared.
    pub darkness_effect_scale: f32,
    /// `calculateDarknessScale` cosine gate — `max(0,
    /// cos((tickCount - partialTicks) * π * 0.025))`.
    pub darkness_pulse: f32,
    /// `GameRenderer.getDarkenWorldAmount` (`0.0..=1.0`): the boss-fight
    /// world darkening.
    pub darken_world: f32,
    /// `DimensionType.ambientLight()` — see [`dimension_ambient_light`].
    pub ambient_light: f32,
    /// `DimensionType.forceBrightLightmap()` — see
    /// [`dimension_force_bright_lightmap`]. The End, and only the End.
    pub force_bright_lightmap: bool,
}

impl Default for LightTextureParams {
    /// Clear Overworld noon with the default gamma: the table the renderer
    /// seeds before the world clock and dimension are known.
    fn default() -> Self {
        Self {
            sky_darken: 1.0,
            sky_flash: false,
            block_flicker: 0.0,
            gamma: 0.5,
            night_vision_factor: 0.0,
            darkness_factor: 0.0,
            darkness_effect_scale: 1.0,
            darkness_pulse: 0.0,
            darken_world: 0.0,
            ambient_light: OVERWORLD_AMBIENT_LIGHT,
            force_bright_lightmap: false,
        }
    }
}

impl LightTextureParams {
    /// `Options.gamma` as the renderer stores it: a `50..=200` percentage
    /// where `100` is Vanilla's `0.5` default.
    pub fn gamma_from_percent(gamma_percent: u16) -> f32 {
        (f32::from(gamma_percent) / 200.0).clamp(0.0, 1.0)
    }

    /// Sky brightness factor `sky_darken * 0.95 + 0.05`, or `1.0` during a
    /// lightning flash.
    pub fn sky_brightness(&self) -> f32 {
        if self.sky_flash {
            1.0
        } else {
            level(self.sky_darken) * 0.95 + 0.05
        }
    }

    /// `darknessFactor` — Vanilla's `f6`, the Darkness effect amount. It is
    /// *not* gamma-scaled: Vanilla reads `Options.darknessEffectScale` here,
    /// never `Options.gamma`.
    pub fn darkness_amount(&self) -> f32 {
        level(self.darkness_factor)
    }

    /// The block-light flicker folded into the block ramp (`flicker + 1.5`).
    pub fn flicker_scale(&self) -> f32 {
        let flicker = if self.block_flicker.is_finite() {
            self.block_flicker
        } else {
            0.0
        };
        (flicker + 1.5).max(0.0)
    }

    /// `calculateDarknessScale * darknessEffectScale` — the amount subtracted
    /// from every channel: `0.45 * f6 * scale * pulse`, with `f6` already
    /// carrying the first scale and the `0.45` riding [`darkness_pulse`].
    pub fn darkness_shade(&self) -> f32 {
        let pulse = level(self.darkness_pulse);
        let scale = level(self.darkness_effect_scale);
        (0.45 * self.darkness_amount() * scale * pulse).max(0.0)
    }
}

/// One light map texel as float RGB, before quantization. `block_light` and
/// `sky_light` are `0..=15` nibbles and clamp; this is the only place the
/// per-texel math lives.
///
/// Vanilla's `updateLightTexture` keeps the two lamps on separate duties:
/// the sky level is only ever *tinted* by `getSkyDarken` and added to the
/// result, while the block level drives the per-channel ramp (and the torch
/// flicker). Swapping them makes torches lose two thirds of their light at
/// midnight and leaves daylight flat around the clock.
pub fn lightmap_rgb(params: &LightTextureParams, block_light: u8, sky_light: u8) -> [f32; 3] {
    let sky_brightness = params.sky_brightness();
    // `f15`: the sky term — sky light scaled by the sky-darken factor.
    let sky_term = get_brightness(params.ambient_light, sky_light) * sky_brightness;
    // `f16`: the ramp base — block light scaled by the torch flicker.
    let ramp = get_brightness(params.ambient_light, block_light) * params.flicker_scale();
    // Vanilla's per-channel block ramp: red is the raw level, green and blue
    // gain progressively more of it, which is why a dim torch trends orange.
    let red = ramp;
    let green = ramp * ((ramp * 0.6 + 0.4) * 0.6 + 0.4);
    let blue = ramp * (ramp * ramp * 0.6 + 0.4);
    let mut color = [red, green, blue];
    // The tint carries the *raw* `getSkyDarken`, before the `0.95/0.05`
    // lift `sky_brightness()` applies.
    let sky_darken = level(params.sky_darken);
    let sky_tint = lerp3([sky_darken, sky_darken, 1.0], [1.0; 3], 0.35);
    if params.force_bright_lightmap {
        // The End replaces block light with a flat constant ambient tint.
        color = clamp3(lerp3(
            color,
            END_CONSTANT_AMBIENT_TINT,
            END_CONSTANT_AMBIENT_BLEND,
        ));
    } else {
        color = [
            color[0] + sky_tint[0] * sky_term,
            color[1] + sky_tint[1] * sky_term,
            color[2] + sky_tint[2] * sky_term,
        ];
        color = lerp3(color, LIGHTMAP_GREY, LIGHTMAP_GREY_BLEND);
        let darken_world = level(params.darken_world);
        if darken_world > 0.0 {
            let dimmed = [
                color[0] * DARKEN_WORLD_TINT[0],
                color[1] * DARKEN_WORLD_TINT[1],
                color[2] * DARKEN_WORLD_TINT[2],
            ];
            color = lerp3(color, dimmed, darken_world);
        }
    }
    let night_vision = level(params.night_vision_factor);
    if night_vision > 0.0 {
        let brightest = color[0].max(color[1]).max(color[2]);
        if brightest < 1.0 {
            let scale = 1.0 / brightest.max(f32::MIN_POSITIVE);
            let normalized = [color[0] * scale, color[1] * scale, color[2] * scale];
            color = lerp3(color, normalized, night_vision);
        }
    }
    if !params.force_bright_lightmap {
        let shade = params.darkness_shade();
        if shade > 0.0 {
            color = [color[0] - shade, color[1] - shade, color[2] - shade];
        }
        color = clamp3(color);
    }
    let gamma = level(params.gamma);
    let weight = (gamma - params.darkness_amount()).max(0.0);
    let curved = [
        gamma_curve(color[0]),
        gamma_curve(color[1]),
        gamma_curve(color[2]),
    ];
    color = lerp3(color, curved, weight);
    clamp3(lerp3(color, LIGHTMAP_GREY, LIGHTMAP_GREY_BLEND))
}

/// One light map texel as the RGBA8 the GPU samples, in `[r, g, b, a]`
/// order. Vanilla packs `0xFF000000 | z<<16 | y<<8 | x` and hands the int to
/// `NativeImage.setPixelRGBA`, which is a little-endian `memPutInt`: the
/// byte at offset 0 — texture red — is `x`, the ramp's red.
///
/// The stored byte is **linear light**, not vanilla's gamma byte. The table is
/// uploaded through an `Rgba8Unorm` texture (`create_linear_data_texture`), so
/// the hardware never decodes it, while the atlas it multiplies *is*
/// `Rgba8UnormSrgb` and therefore arrives linear. Vanilla multiplies two
/// gamma bytes into a `GL_RGBA8` surface; to land on the same display value
/// the whole product has to be linear, so the light map is the lane that has
/// to cross the boundary. `round` (not vanilla's truncation) keeps the
/// storage error symmetric around the exact value; the darkest texel is well
/// under one LSB either way.
pub fn lightmap_rgba(params: &LightTextureParams, block_light: u8, sky_light: u8) -> [u8; 4] {
    let rgb = lightmap_rgb(params, block_light, sky_light);
    [
        (srgb_to_linear(rgb[0]) * 255.0).round() as u8,
        (srgb_to_linear(rgb[1]) * 255.0).round() as u8,
        (srgb_to_linear(rgb[2]) * 255.0).round() as u8,
        255,
    ]
}

/// The 16×16 light map: `texels[block * 16 + sky]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightTexture {
    params: LightTextureParams,
    texels: [[u8; 4]; LIGHT_TEXTURE_LEN * LIGHT_TEXTURE_LEN],
}

impl Default for LightTexture {
    fn default() -> Self {
        Self::new(LightTextureParams::default())
    }
}

impl LightTexture {
    /// Build the full table for `params`.
    pub fn new(params: LightTextureParams) -> Self {
        let mut texture = Self {
            params,
            texels: [[0; 4]; LIGHT_TEXTURE_LEN * LIGHT_TEXTURE_LEN],
        };
        texture.write_all();
        texture
    }

    /// Rebuild in place when `params` changed. Returns whether any texel was
    /// rewritten, so a steady frame does no work.
    pub fn update(&mut self, params: LightTextureParams) -> bool {
        if self.params == params {
            return false;
        }
        self.params = params;
        self.write_all();
        true
    }

    /// The parameters this table was built from.
    pub fn params(&self) -> LightTextureParams {
        self.params
    }

    fn write_all(&mut self) {
        for block in 0..LIGHT_TEXTURE_LEN {
            for sky in 0..LIGHT_TEXTURE_LEN {
                self.texels[block * LIGHT_TEXTURE_LEN + sky] =
                    lightmap_rgba(&self.params, block as u8, sky as u8);
            }
        }
    }

    /// The RGBA8 texel at `(block_light, sky_light)`; both clamp to `0..=15`.
    pub fn texel(&self, block_light: u8, sky_light: u8) -> [u8; 4] {
        self.texels[usize::from(block_light.min(15)) * LIGHT_TEXTURE_LEN
            + usize::from(sky_light.min(15))]
    }

    /// The texel's strongest channel as `0.0..=1.0` **linear light** — what a
    /// lit surface samples the light map for when it has one scalar to spend.
    pub fn brightness(&self, block_light: u8, sky_light: u8) -> f32 {
        let texel = self.texel(block_light, sky_light);
        f32::from(texel[0].max(texel[1]).max(texel[2])) / 255.0
    }

    /// The whole table in GPU upload order: row `sky_light`, column
    /// `block_light`, four bytes per texel — the layout a `16x16`
    /// `Rgba8Unorm` texture samples at `(block, sky) / 16`.
    pub fn upload_bytes(&self) -> [u8; LIGHT_TEXTURE_LEN * LIGHT_TEXTURE_LEN * 4] {
        let mut bytes = [0; LIGHT_TEXTURE_LEN * LIGHT_TEXTURE_LEN * 4];
        for sky in 0..LIGHT_TEXTURE_LEN {
            for block in 0..LIGHT_TEXTURE_LEN {
                let texel = self.texels[block * LIGHT_TEXTURE_LEN + sky];
                let at = (sky * LIGHT_TEXTURE_LEN + block) * 4;
                bytes[at..at + 4].copy_from_slice(&texel);
            }
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-5,
            "expected {expected}, got {actual}"
        );
    }

    /// IEC 61966-2-1 EOTF written out here rather than called through
    /// `megu_client_mesh::color`, so a typo in the shared helper cannot hide
    /// behind itself in these assertions.
    fn srgb_eotf(channel: f32) -> f32 {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    /// The inverse (the encode the `_SRGB` attachment performs on store).
    fn srgb_oetf(channel: f32) -> f32 {
        if channel <= 0.0031308 {
            channel * 12.92
        } else {
            1.055 * channel.powf(1.0 / 2.4) - 0.055
        }
    }

    #[test]
    fn light_curve_uses_the_four_minus_three_ramp() {
        approx(light_curve(0.0), 0.0);
        // 0.5 / (4 - 1.5) = 0.2 — the retired ramp gave 0.25 here.
        approx(light_curve(0.5), 0.2);
        approx(light_curve(1.0), 1.0);
        approx(light_curve(f32::NAN), 0.0);
        approx(light_curve(4.0), 1.0);
    }

    #[test]
    fn brightness_floors_at_the_dimension_ambient_light() {
        approx(get_brightness(OVERWORLD_AMBIENT_LIGHT, 0), 0.0);
        approx(get_brightness(NETHER_AMBIENT_LIGHT, 0), 0.1);
        // `dimension_type/the_end.json` says `ambient_light: 0.0`: the End's
        // brightness is the `forceBrightLightmap` lerp, never a floor.
        approx(get_brightness(END_AMBIENT_LIGHT, 0), 0.0);
        for ambient in [
            OVERWORLD_AMBIENT_LIGHT,
            NETHER_AMBIENT_LIGHT,
            END_AMBIENT_LIGHT,
        ] {
            approx(get_brightness(ambient, 15), 1.0);
            let mut previous = -1.0;
            for light in 0..=15u8 {
                let brightness = get_brightness(ambient, light);
                assert!(brightness >= ambient - 1.0e-6);
                assert!(brightness >= previous);
                previous = brightness;
            }
        }
    }

    #[test]
    fn gamma_curve_is_one_minus_the_fourth_power() {
        approx(gamma_curve(0.0), 0.0);
        approx(gamma_curve(1.0), 1.0);
        approx(gamma_curve(0.5), 0.9375);
        approx(gamma_curve(f32::NAN), 0.0);
    }

    #[test]
    fn sky_darken_matches_the_vanilla_day_shape() {
        approx(vanilla_sky_darken(6_000, 0.0, 0.0), 1.0);
        approx(vanilla_sky_darken(18_000, 0.0, 0.0), 0.2);
        // Rain and thunder dim the sky ramp without reaching zero.
        let rainy = vanilla_sky_darken(6_000, 1.0, 1.0);
        assert!(rainy < 1.0 && rainy > 0.2);
        // Every tick of the day stays finite and inside the vanilla range.
        for tick in 0..24_000u64 {
            let value = vanilla_sky_darken(tick, 0.0, 0.0);
            assert!((0.2..=1.0).contains(&value), "tick {tick} -> {value}");
        }
    }

    /// `ClientLevel.getSkyDarken` runs on `DimensionType.timeOfDay(long)`, the
    /// eased clock, not the raw `-0.25` day phase. The easing is invisible at
    /// the four cardinal ticks and worth a whole shadow band on the dawn/dusk
    /// shoulders, which is exactly where the old phase-only curve was dark:
    /// tick 0 read `0.36` instead of `0.704`, tick 116 `0.409` instead of
    /// `0.753` (bytecode `dwy.a(J)F`; `fzf.g(F)` 0..79).
    #[test]
    fn sky_darken_runs_on_the_eased_dimension_clock() {
        approx(vanilla_sky_darken(0, 0.0, 0.0), 0.704_297_5);
        approx(vanilla_sky_darken(12_000, 0.0, 0.0), 0.704_296_6);
        // The raw phase is the negative control: same cardinal anchors, and a
        // quarter of the range away at sunrise.
        let raw_phase = |tick: u64| {
            let phase = (tick as f32 / 24_000.0 - 0.25).rem_euclid(1.0);
            let clamped = ((phase * std::f32::consts::TAU).cos() * 2.0 + 0.2).clamp(0.0, 1.0);
            clamped * 0.8 + 0.2
        };
        approx(raw_phase(6_000), 1.0);
        approx(raw_phase(18_000), 0.2);
        assert!((vanilla_sky_darken(116, 0.0, 0.0) - raw_phase(116)).abs() > 0.3);
        assert!((vanilla_sky_darken(0, 0.0, 0.0) - raw_phase(0)).abs() > 0.3);
        // Dawn and dusk are mirror images, and the eased curve stays monotone
        // through both shoulders.
        approx(
            vanilla_sky_darken(0, 0.0, 0.0),
            vanilla_sky_darken(12_000, 0.0, 0.0),
        );
        for tick in 0..600u64 {
            assert!(vanilla_sky_darken(tick, 0.0, 0.0) <= vanilla_sky_darken(tick + 1, 0.0, 0.0));
        }
    }

    #[test]
    fn table_is_16x16_and_matches_the_single_texel_lookup() {
        let params = LightTextureParams::default();
        let texture = LightTexture::new(params);
        for block in [0u8, 4, 15] {
            for sky in [0u8, 8, 15] {
                let texel = lightmap_rgba(&params, block, sky);
                assert_eq!(texture.texel(block, sky), texel, "texel ({block}, {sky})");
                assert_eq!(
                    texture.brightness(block, sky),
                    f32::from(texel[0].max(texel[1]).max(texel[2])) / 255.0
                );
            }
        }
        // Out-of-range nibbles clamp to the top corner.
        assert_eq!(texture.texel(200, 200), texture.texel(15, 15));
        // Full block light in clear noon is essentially white.
        assert!(texture.brightness(15, 0) > 0.95);
        // Absolute darkness stays measurable rather than black.
        assert!(texture.brightness(0, 0) > 0.0);
    }

    #[test]
    fn upload_bytes_transpose_block_into_columns() {
        let texture = LightTexture::default();
        let bytes = texture.upload_bytes();
        assert_eq!(bytes.len(), 16 * 16 * 4);
        for sky in [0usize, 7, 15] {
            for block in [0usize, 3, 15] {
                let at = (sky * 16 + block) * 4;
                assert_eq!(
                    &bytes[at..at + 4],
                    &texture.texel(block as u8, sky as u8),
                    "upload texel ({block}, {sky})"
                );
            }
        }
    }

    #[test]
    fn rebuild_is_keyed_on_the_whole_parameter_set() {
        let mut texture = LightTexture::default();
        assert!(!texture.update(LightTextureParams::default()));
        let night = LightTextureParams {
            sky_darken: 0.2,
            ..LightTextureParams::default()
        };
        assert!(texture.update(night));
        assert_eq!(texture.params(), night);
        assert!(!texture.update(night));
        // `sky_darken` only scales the *sky* term, so a torch-lit texel holds
        // its light while open sky dims.
        assert_eq!(
            texture.texel(15, 0),
            LightTexture::default().texel(15, 0),
            "sky darken must not dim block light"
        );
        assert!(texture.texel(0, 15) < LightTexture::default().texel(0, 15));
    }

    /// A full torch in clear weather is white around the clock: the block
    /// ramp never touches `getSkyDarken`. Swapping the two factors made
    /// midnight torches read `83,83,125`. The bytes asserted here are the
    /// linear storage of vanilla's gamma `252`.
    #[test]
    fn torch_holds_its_light_at_both_ends_of_the_day() {
        let day = LightTexture::new(LightTextureParams {
            sky_darken: vanilla_sky_darken(6_000, 0.0, 0.0),
            ..LightTextureParams::default()
        });
        let midnight = LightTexture::new(LightTextureParams {
            sky_darken: vanilla_sky_darken(18_000, 0.0, 0.0),
            ..LightTextureParams::default()
        });
        assert_eq!(day.texel(15, 0), [249, 249, 249, 255]);
        assert_eq!(midnight.texel(15, 0), [249, 249, 249, 255]);
    }

    /// Open sky follows the clock: bright white at noon, dim and blue at
    /// midnight. The old factor swap left it at `252` all day. The bytes are
    /// vanilla's gamma `251,251,251` and `80,80,125` decoded into linear
    /// storage (`246` and `21,21,53`).
    #[test]
    fn open_sky_tracks_the_world_clock() {
        let day = LightTexture::new(LightTextureParams {
            sky_darken: vanilla_sky_darken(6_000, 0.0, 0.0),
            ..LightTextureParams::default()
        });
        let midnight = LightTexture::new(LightTextureParams {
            sky_darken: vanilla_sky_darken(18_000, 0.0, 0.0),
            ..LightTextureParams::default()
        });
        assert_eq!(day.texel(0, 15), [246, 246, 246, 255]);
        assert_eq!(midnight.texel(0, 15), [21, 21, 53, 255]);
        // Night sky leans blue; the ramp itself is grey for zero block light.
        let [red, _, blue, _] = midnight.texel(0, 15);
        assert!(blue > red);
    }

    /// A half-lit torch keeps Vanilla's warm ramp: red above green above
    /// blue. The old code drove the ramp from sky light, so `(7, 0)` read
    /// neutral grey `105,105,105`. Vanilla's gamma `133,111,82` stores here as
    /// the linear `61,41,22`.
    #[test]
    fn mid_torch_keeps_the_warm_ramp() {
        let texture = LightTexture::default();
        let [red, green, blue, alpha] = texture.texel(7, 0);
        assert_eq!([red, green, blue, alpha], [61, 41, 22, 255]);
        assert!(red > green && green > blue, "torch ramp is not warm");
    }

    /// The same three samples through the float path, so a regression shows
    /// up in `lightmap_rgb` even if the byte quantization is retuned. The
    /// stored byte is the *decoded* value: `round(eotf(v) * 255)`.
    #[test]
    fn lightmap_rgb_matches_the_sampled_bytes() {
        let params = LightTextureParams::default();
        for (block, sky) in [(15u8, 0u8), (7, 0), (0, 15), (0, 0), (4, 4)] {
            let rgb = lightmap_rgb(&params, block, sky);
            let bytes = lightmap_rgba(&params, block, sky);
            for channel in 0..3 {
                assert_eq!(
                    bytes[channel],
                    (srgb_eotf(rgb[channel]) * 255.0).round() as u8,
                    "channel {channel} at ({block}, {sky})"
                );
            }
            assert_eq!(bytes[3], 255, "alpha is never gamma-encoded");
        }
    }

    /// The single defect this migration fixes: the table used to hold vanilla's
    /// gamma byte and the shader multiplied it against an sRGB-decoded atlas.
    /// A vanilla `19` (gamma 0.2, the shadow band) now stores as the linear
    /// `8`, and the encode on store brings it back to `19` instead of `60`.
    #[test]
    fn stored_texels_are_linear_light_not_gamma_bytes() {
        let params = LightTextureParams {
            sky_darken: 1.0,
            ..LightTextureParams::default()
        };
        for (block, sky) in [(0u8, 0u8), (7, 0), (0, 15), (15, 0), (4, 9)] {
            let gamma = lightmap_rgb(&params, block, sky);
            let stored = lightmap_rgba(&params, block, sky);
            for channel in 0..3 {
                let vanilla_byte = (gamma[channel] * 255.0) as u8;
                assert_eq!(
                    stored[channel],
                    (srgb_eotf(gamma[channel]) * 255.0).round() as u8,
                    "channel {channel} at ({block}, {sky}) is not linearised"
                );
                // The whole point: the stored value is NOT vanilla's byte.
                if vanilla_byte > 0 {
                    assert!(
                        stored[channel] <= vanilla_byte,
                        "linear storage must not brighten ({block}, {sky})"
                    );
                }
            }
        }
        // A mid-shadow texel loses most of its value on the way to linear.
        let shadow = lightmap_rgba(&params, 0, 4);
        assert!(
            shadow[0] < 32,
            "a dark texel must land near the bottom of the range, got {shadow:?}"
        );
    }

    /// End-to-end byte oracle for the light map lane: a white albedo times the
    /// stored texel, encoded once by the `_SRGB` attachment, must land on the
    /// vanilla gamma byte it was derived from. The old code read `+98` here
    /// (a vanilla `51` displayed as `149`).
    ///
    /// The tolerance is the price of storing linear light in eight bits: one
    /// code is one code everywhere above the shadow band, but near black the
    /// quantisation step is worth a few display codes — far cheaper than the
    /// three-fold lift the gamma byte produced.
    #[test]
    fn a_white_surface_displays_the_vanilla_light_level() {
        let params = LightTextureParams::default();
        for (block, sky) in [(0u8, 15u8), (4, 0), (7, 0), (0, 0)] {
            let vanilla = lightmap_rgb(&params, block, sky);
            let stored = lightmap_rgba(&params, block, sky);
            for channel in 0..3 {
                let displayed = srgb_oetf(f32::from(stored[channel]) / 255.0) * 255.0;
                let expected = vanilla[channel] * 255.0;
                let tolerance = if expected >= 32.0 { 1.5 } else { 4.0 };
                assert!(
                    (displayed - expected).abs() <= tolerance,
                    "({block}, {sky}) channel {channel}: displays {displayed}, \
                     vanilla writes {expected}"
                );
            }
        }
    }

    /// The upload is `[r, g, b, a]`, not Vanilla's packed-int byte order read
    /// backwards: the shader samples `.rgb` per channel against albedo.
    #[test]
    fn rgba_upload_keeps_red_in_the_red_channel() {
        let params = LightTextureParams::default();
        let warm = lightmap_rgba(&params, 7, 0);
        assert!(warm[0] > warm[1] && warm[1] > warm[2]);
        assert_eq!(warm[3], 255);
    }

    #[test]
    fn night_vision_scale_fades_only_over_the_last_200_ticks() {
        // No fade while the effect has more than 200 ticks left, and the
        // protocol's infinite sentinel never fades.
        approx(night_vision_scale(400, 0.0), 1.0);
        approx(night_vision_scale(-1, 0.0), 1.0);
        approx(night_vision_scale(201, 0.0), 1.0);
        // Inside the window it is the `0.7 + 0.3 sin` curve.
        approx(night_vision_scale(200, 0.0), 0.7);
        approx(night_vision_scale(100, 0.0), 0.7);
        approx(night_vision_scale(0, 0.0), 0.7);
        let mid = night_vision_scale(5, 0.0);
        approx(mid, 0.7 + 0.3 * (5.0 * std::f32::consts::PI * 0.2).sin());
        assert!((0.4..=1.0).contains(&mid));
    }

    #[test]
    fn darkness_pulse_flashes_on_the_eighty_tick_period() {
        // `cos(tick * π * 0.025)` peaks at tick 0 and is clamped away on the
        // negative half.
        approx(darkness_pulse(0, 0.0), 1.0);
        approx(darkness_pulse(80, 0.0), 1.0);
        approx(darkness_pulse(40, 0.0), 0.0);
        // Quarter period is the positive lobe's peak; the half period is
        // where the cosine crosses zero.
        approx(darkness_pulse(20, 0.0), 0.0);
        assert!(darkness_pulse(10, 0.0) > 0.0);
        // The phase reduces modulo the period, so late ticks stay exact.
        approx(darkness_pulse(80_000, 0.0), 1.0);
        approx(darkness_pulse(0, 1.0), darkness_pulse(79, 0.0));
    }

    #[test]
    fn block_flicker_stays_a_small_signed_wobble() {
        let mut flicker = 0.0;
        let mut peak: f32 = 0.0;
        for tick in 0..20_000u64 {
            flicker = block_flicker_step(flicker, tick);
            assert!(flicker.is_finite());
            peak = peak.max(flicker.abs());
        }
        // Vanilla's recursion is bounded by `0.1 / (1 - 0.9)`; in practice it
        // wanders a few percent and never approaches the bound.
        assert!(peak < 0.35, "flicker drifted to {peak}");
        assert!(peak > 0.0, "flicker never moved");
        // Deterministic for a given tick, so the table key is reproducible.
        assert_eq!(block_flicker_step(0.0, 7), block_flicker_step(0.0, 7));
        assert_ne!(block_flicker_step(0.0, 7), block_flicker_step(0.0, 8));
        // The lane reaches the table: flicker scales the block ramp, so a
        // positive sample brightens a torch texel and a negative one dims it.
        let warm = LightTexture::new(LightTextureParams {
            block_flicker: 0.1,
            ..LightTextureParams::default()
        })
        .texel(7, 0);
        let cool = LightTexture::new(LightTextureParams {
            block_flicker: -0.1,
            ..LightTextureParams::default()
        })
        .texel(7, 0);
        assert!(warm[0] > cool[0], "flicker did not reach the block ramp");
    }

    #[test]
    fn night_vision_brightens_while_darkness_dims() {
        let base = LightTextureParams::default();
        let mut night_vision = base;
        night_vision.night_vision_factor = 1.0;
        let mut darkness = base;
        darkness.darkness_factor = 1.0;
        darkness.darkness_pulse = 1.0;
        let plain = LightTexture::new(base);
        let lit = LightTexture::new(night_vision);
        let dim = LightTexture::new(darkness);
        for block in [0u8, 8, 15] {
            for sky in [0u8, 8, 15] {
                let plain = plain.brightness(block, sky);
                let lit = lit.brightness(block, sky);
                let dim = dim.brightness(block, sky);
                assert!(lit >= plain - 1.0e-6, "night vision dimmed ({block}, {sky})");
                assert!(dim <= plain + 1.0e-6, "darkness brightened ({block}, {sky})");
            }
        }
        // The Darkness shade is `0.45 * factor * pulse` with no gamma factor,
        // and it vanishes when the cosine gate is closed.
        let mut closed = darkness;
        closed.darkness_pulse = 0.0;
        approx(darkness.darkness_shade(), 0.45);
        approx(closed.darkness_shade(), 0.0);
        // Gamma does not scale the shade — only the not-gamma lerp weight.
        let mut high_gamma = darkness;
        high_gamma.gamma = 1.0;
        approx(high_gamma.darkness_shade(), 0.45);
    }

    #[test]
    fn darkness_scale_applies_to_f6_and_again_to_f7() {
        let mut params = LightTextureParams {
            darkness_factor: 0.5,
            darkness_pulse: 1.0,
            ..LightTextureParams::default()
        };
        approx(params.darkness_shade(), 0.45 * 0.5);
        params.darkness_effect_scale = 0.5;
        // `f6 = g * scale` is already in darkness_factor; `f7` multiplies the
        // calculateDarknessScale result by the same scale again.
        approx(params.darkness_shade(), 0.45 * 0.5 * 0.5);
        params.darkness_pulse = 0.0;
        approx(params.darkness_shade(), 0.0);
    }

    #[test]
    fn nether_and_end_floors_reach_the_table() {
        let nether = LightTextureParams {
            ambient_light: NETHER_AMBIENT_LIGHT,
            ..LightTextureParams::default()
        };
        let nether_texture = LightTexture::new(nether);
        let end = LightTextureParams {
            ambient_light: END_AMBIENT_LIGHT,
            force_bright_lightmap: true,
            ..LightTextureParams::default()
        };
        let end_texture = LightTexture::new(end);
        assert!(nether_texture.brightness(0, 0) > 0.0);
        assert!(end_texture.brightness(0, 0) > nether_texture.brightness(0, 0));
        // The End matrix never leaves the unit cube.
        for block in 0..16u8 {
            for sky in 0..16u8 {
                let rgb = lightmap_rgb(&end, block, sky);
                assert!(rgb.iter().all(|channel| (0.0..=1.0).contains(channel)));
            }
        }
        // The matrix is `lerp(vec3(0.99, 1.12, 1.0), 0.25)` toward white: a
        // `0.75` measure of the tint plus a `0.25` measure of white.
        for channel in 0..3 {
            let blended = lerp(
                END_CONSTANT_AMBIENT_TINT[channel],
                1.0,
                END_CONSTANT_AMBIENT_BLEND,
            );
            approx(blended, [0.9925, 1.09, 1.0][channel]);
        }
    }

    #[test]
    fn gamma_percent_maps_onto_the_vanilla_slider() {
        approx(LightTextureParams::gamma_from_percent(100), 0.5);
        approx(LightTextureParams::gamma_from_percent(0), 0.0);
        approx(LightTextureParams::gamma_from_percent(200), 1.0);
        approx(LightTextureParams::gamma_from_percent(40), 0.2);
    }

    #[test]
    fn dimension_helpers_match_the_three_vanilla_palettes() {
        approx(dimension_ambient_light(0), OVERWORLD_AMBIENT_LIGHT);
        approx(dimension_ambient_light(1), NETHER_AMBIENT_LIGHT);
        approx(dimension_ambient_light(2), END_AMBIENT_LIGHT);
        approx(dimension_ambient_light(9), OVERWORLD_AMBIENT_LIGHT);
    }

    /// Audit LGHT-3: the two `DimensionSpecialEffects` booleans are distinct
    /// and belong to different dimensions — `forceBrightLightmap` is the End
    /// (`EndEffects` ctor `(.., iconst_1, iconst_0)`) and
    /// `constantAmbientLight` is the Nether (`NetherEffects` ctor
    /// `(.., iconst_0, iconst_1)`). Overworld sets neither.
    #[test]
    fn the_dimension_predicates_are_not_interchangeable() {
        // dimension kind, forceBrightLightmap, constantAmbientLight
        let table = [
            (0u8, false, false), // OverworldEffects (192.0, true, NORMAL, 0, 0)
            (1u8, false, true),  // NetherEffects    (NaN, true, NONE, 0, 1)
            (2u8, true, false),  // EndEffects       (NaN, false, END, 1, 0)
        ];
        for (kind, force_bright, constant_ambient) in table {
            assert_eq!(
                dimension_force_bright_lightmap(kind),
                force_bright,
                "forceBrightLightmap for dimension kind {kind}"
            );
            assert_eq!(
                dimension_constant_ambient_light(kind),
                constant_ambient,
                "constantAmbientLight for dimension kind {kind}"
            );
        }
        // Unknown ids read as Overworld, exactly like `dimension_ambient_light`.
        assert!(!dimension_force_bright_lightmap(9));
        assert!(!dimension_constant_ambient_light(9));
    }

    /// The light map's brightening block follows `forceBrightLightmap`, so it
    /// must trip on the End and stay off in the Nether — the Nether's flat
    /// `0.9` is a face shade, not a light map tint.
    #[test]
    fn only_the_end_brightens_the_light_map() {
        let params_with = |force: bool| LightTextureParams {
            force_bright_lightmap: force,
            ..LightTextureParams::default()
        };
        let plain = LightTexture::new(params_with(false));
        let bright = LightTexture::new(params_with(true));
        assert!(bright.brightness(0, 0) > plain.brightness(0, 0));
        assert!(dimension_force_bright_lightmap(2));
        assert!(!dimension_force_bright_lightmap(1));
    }

    /// Bytecode-verified reference vectors from the pinned 1.21.1 client jar.
    ///
    /// Generated by `tools/vanilla_lightmap_sky_oracle.py --emit-rust-test`: every
    /// constant is read out of the class file at the offset the JVM executes
    /// it (`LightTexture.updateLightTexture` / `getBrightness` /
    /// `calculateDarknessScale`, `ClientLevel.getSkyDarken`), so this pin
    /// fails when the jar, a constant or the equation order drifts.
    ///
    /// Each vector is `(block_light, sky_light, vanilla RGBA, stored RGBA)`,
    /// where `vanilla` is the byte `NativeImage.setPixelRGBA` receives
    /// (`(int)(channel * 255)`) and `stored` is the linear byte this module
    /// uploads (`round(srgb_to_linear(channel) * 255)`).
    fn assert_reference(params: &LightTextureParams, vectors: &[(u8, u8, [u8; 4], [u8; 4])]) {
        for &(block, sky, vanilla, stored) in vectors {
            let rgb = lightmap_rgb(params, block, sky);
            for channel in 0..3 {
                assert_eq!(
                    (rgb[channel] * 255.0) as u8,
                    vanilla[channel],
                    "vanilla byte at ({block}, {sky})"
                );
            }
            assert_eq!(
                lightmap_rgba(params, block, sky),
                stored,
                "stored byte at ({block}, {sky})"
            );
        }
    }

    #[test]
    fn reference_vectors_match_the_bytecode_oracle() {
        {
            // Overworld, day time 6000, clear.
            // clock: day time 6000, rain 0.0, thunder 0.0 -> sky darken 1.0.
            let params = LightTextureParams::default();
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [25, 25, 25, 255], [3, 3, 3, 255]),
                    (0u8, 15u8, [251, 251, 251, 255], [246, 246, 246, 255]),
                    (7u8, 0u8, [133, 111, 82, 255], [61, 41, 22, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [165, 157, 148, 255], [97, 86, 76, 255]),
                ],
            );
        }
        {
            // Overworld, day time 18000, clear.
            // clock: day time 18000, rain 0.0, thunder 0.0 -> sky darken 0.2.
            let params = LightTextureParams {
                sky_darken: 0.2,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [25, 25, 25, 255], [3, 3, 3, 255]),
                    (0u8, 15u8, [80, 80, 125, 255], [21, 21, 53, 255]),
                    (7u8, 0u8, [133, 111, 82, 255], [61, 41, 22, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [96, 81, 81, 255], [30, 21, 21, 255]),
                ],
            );
        }
        {
            // Overworld, day time 6000, rain 1.0.
            // clock: day time 6000, rain 1.0, thunder 0.0 -> sky darken 0.75.
            let params = LightTextureParams {
                sky_darken: 0.75,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [25, 25, 25, 255], [3, 3, 3, 255]),
                    (0u8, 15u8, [206, 206, 222, 255], [159, 159, 188, 255]),
                    (7u8, 0u8, [133, 111, 82, 255], [61, 41, 22, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [142, 131, 131, 255], [69, 58, 58, 255]),
                ],
            );
        }
        {
            // Overworld, day time 6000, rain and thunder 1.0.
            // clock: day time 6000, rain 1.0, thunder 1.0 -> sky darken 0.578125.
            let params = LightTextureParams {
                sky_darken: 0.578125,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [25, 25, 25, 255], [3, 3, 3, 255]),
                    (0u8, 15u8, [173, 173, 201, 255], [107, 107, 149, 255]),
                    (7u8, 0u8, [133, 111, 82, 255], [61, 41, 22, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [126, 113, 117, 255], [54, 43, 46, 255]),
                ],
            );
        }
        {
            // Nether, fixed time 18000, clear.
            // clock: day time 18000, rain 0.0, thunder 0.0 -> sky darken 0.2.
            let params = LightTextureParams {
                sky_darken: 0.2,
                ambient_light: 0.1,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [98, 80, 67, 255], [32, 21, 15, 255]),
                    (0u8, 15u8, [132, 118, 143, 255], [60, 47, 70, 255]),
                    (7u8, 0u8, [167, 147, 118, 255], [99, 75, 46, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [143, 123, 111, 255], [70, 51, 41, 255]),
                ],
            );
        }
        {
            // The End, fixed time 6000, forceBrightLightmap.
            // clock: day time 6000, rain 0.0, thunder 0.0 -> sky darken 1.0.
            let params = LightTextureParams {
                force_bright_lightmap: true,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [121, 131, 121, 255], [49, 58, 50, 255]),
                    (0u8, 15u8, [121, 131, 121, 255], [49, 58, 50, 255]),
                    (7u8, 0u8, [173, 169, 148, 255], [108, 102, 76, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [148, 149, 133, 255], [76, 77, 61, 255]),
                ],
            );
        }
        {
            // Overworld midnight with Night Vision 1.0.
            // clock: day time 18000, rain 0.0, thunder 0.0 -> sky darken 0.2.
            let params = LightTextureParams {
                sky_darken: 0.2,
                night_vision_factor: 1.0,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (0u8, 15u8, [190, 190, 252, 255], [132, 132, 249, 255]),
                    (7u8, 0u8, [252, 223, 183, 255], [249, 189, 122, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [252, 226, 226, 255], [249, 195, 194, 255]),
                ],
            );
        }
        {
            // Overworld noon with a fully blended Darkness effect.
            // clock: day time 6000, rain 0.0, thunder 0.0 -> sky darken 1.0.
            let params = LightTextureParams {
                darkness_factor: 1.0,
                darkness_pulse: 1.0,
                ..LightTextureParams::default()
            };
            assert_reference(
                &params,
                &[
                    (0u8, 0u8, [7, 7, 7, 255], [1, 1, 1, 255]),
                    (0u8, 15u8, [139, 139, 139, 255], [67, 67, 67, 255]),
                    (7u8, 0u8, [7, 7, 7, 255], [1, 1, 1, 255]),
                    (15u8, 0u8, [252, 252, 252, 255], [249, 249, 249, 255]),
                    (4u8, 9u8, [7, 7, 7, 255], [1, 1, 1, 255]),
                ],
            );
        }
    }
}
