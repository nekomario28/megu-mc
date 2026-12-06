// SPDX-License-Identifier: LGPL-3.0-or-later
//! Software item-icon visual helpers.
//!
//! This module intentionally stays independent of the GPU renderer: it turns
//! already decoded vanilla sprite RGBA into inventory/hotbar icons, applies
//! the enchanted-glint texture transform in CPU memory, and adapts official
//! extra assets for platform/window use. No Mojang asset bytes are bundled.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use megu_client::visual_facts::{ItemColorProvider, ItemColorProviderKind};
use megu_client_mesh::glint::{
    glint_composite, glint_fade, glint_scroll, glint_speed_or_default, glint_strength_or_default,
    glint_uv, GlintVariant, DEFAULT_GLINT_SPEED, DEFAULT_GLINT_STRENGTH, GLINT_DISCARD_ALPHA,
};

use crate::held_item_model::{ItemDisplayPose, ItemDisplayTransform, MODEL_UNITS_PER_BLOCK};
use crate::vanilla_i18n_data::VanillaTextsAndFonts;
use crate::vanilla_official_extras::{VanillaOfficialExtras, WindowIconRgba};

/// Maximum dimension accepted by the software isometric rasterizer.
///
/// GUI icons are normally 16×16 or 32×32. The cap keeps a malformed caller
/// dimension from becoming an unbounded allocation while leaving high-DPI
/// resource-pack icons comfortably in range.
pub const MAX_ISOMETRIC_ICON_SIZE: u32 = 1024;

/// Directional face lighting used by Minecraft's inventory block rendering.
///
/// Vanilla has no per-direction table: `light.glsl`'s `minecraft_mix_light`
/// evaluates `min(1, (max(0, L0·n) + max(0, L1·n)) * 0.6 + 0.4)` with the
/// `Lighting` static pair `L0 = normalize(0.2, 1, -0.7)`,
/// `L1 = normalize(-0.2, 1, 0.7)`, the normal pose-transformed, and the
/// `display.gui` rotation `[30, 225, 0]` of `models/block/block.json` composed
/// with `GuiGraphics.renderItem`'s `scale(16, -16, 16)`. Those three inputs give
/// top `1.000`, EAST `0.651` and NORTH `0.400` — the two visible side faces of
/// the GUI cube projection.
pub const ISO_TOP_LIGHT: f32 = 1.0;
pub const ISO_LEFT_LIGHT: f32 = 0.651;
pub const ISO_RIGHT_LIGHT: f32 = 0.400;

/// One borrowed RGBA8 sprite in tightly packed row-major order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpriteRgba<'a> {
    /// Texel width.
    pub width: u32,
    /// Texel height.
    pub height: u32,
    /// `width * height * 4` bytes, RGBA8.
    pub rgba: &'a [u8],
}

impl<'a> SpriteRgba<'a> {
    /// Construct a borrowed sprite view.
    pub const fn new(width: u32, height: u32, rgba: &'a [u8]) -> Self {
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Whether dimensions are nonzero and exactly match the byte slice.
    pub fn is_valid(self) -> bool {
        rgba_len(self.width, self.height) == Some(self.rgba.len())
    }
}

fn rgba_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)
}

fn in_unit_range(value: f32) -> bool {
    const EPSILON: f32 = 1.0e-6;
    (-EPSILON..=1.0 + EPSILON).contains(&value)
}

// ---------------------------------------------------------------------------
// `ItemColors` — the vanilla item tint provider
// ---------------------------------------------------------------------------
//
// Vanilla (`fhu` = `client.color.item.ItemColors`) is a registry of
// `ItemColor` implementations looked up by item id; `ItemColors.createDefault`
// (`fhu.a(fhq)`, offsets 8-321) registers exactly these providers:
//
// * leather armour, horse armour and wolf armour — the `minecraft:dyed_color`
//   component, `0xFFA06540` when absent for leather (`ldc -6265536`) and `0` for
//   wolf armour, applied to `tintIndex == 0` (leather) / `== 1` (wolf armour);
// * potions, splash/lingering potions and tipped arrows —
//   `PotionContents.getColorOr(0xFF385DC6)`, applied to `tintIndex == 0`;
// * firework stars — `FireworkExplosion.getColors()`, `0xFF8A8A8A` when the
//   explosion names no colour, averaged per channel, applied to
//   `tintIndex == 1`;
// * every `SpawnEggItem` — two colours, background at `tintIndex == 0` and
//   highlight at `tintIndex == 1`;
// * filled maps — `MapItemColor.calculate()`, default `0xFF46402E`;
// * eleven block items and one foliage block item — the same
//   `BlockColors`/`FoliageColor` answers the block path uses, including
//   `GrassColor.getDefaultColor` and `FoliageColor.getDefaultColor`.
//
// The *algorithms* above live here. Which item id uses which provider — and
// each provider's default colour — is vanilla **code**, so it is content, and it
// is transported: the pinned jar's `ItemColors.createDefault` registration list
// is extracted into the `item_color_providers` section of the graphics facts by
// `tools/vanilla_graphics_facts.py`, parsed by `megu_client::visual_facts` (the
// one production reader of that artifact), and handed to
// [`ItemColors::from_providers`]. [`ItemColors::from_live_facts`] is the
// production path: it takes the process-wide facts, and an artifact that
// predates the section yields an empty registry — the documented no-fact path,
// reported once — rather than guessing leather/brown for a name that merely
// looks like armour. Callers with a report must surface
// [`ItemColors::is_empty`] so missing rows are visible instead of silent.

/// Which vanilla `ItemColor` implementation a rule selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemColorKind {
    /// `DyedItemColor.getOrDefault(stack, 0xFFA06540)` — leather armour.
    Dyed,
    /// `DyedItemColor.getOrDefault(stack, 0)` — wolf armour's dyed layer.
    WolfArmor,
    /// `PotionContents.getColorOr(0xFF385DC6)`.
    Potion,
    /// `SpawnEggItem.getColor(tintIndex)`: background then highlight.
    SpawnEgg,
    /// `FireworkExplosion.getColors()`'s per-channel mean, `0xFF8A8A8A` empty.
    Firework,
    /// `MapItemColor.calculate()`, default `0xFF46402E`.
    Map,
    /// `GrassColor.getDefaultColor()` / `BiomeColors.getAverageGrassColor`.
    Grass,
    /// `FoliageColor.getDefaultColor()` and its birch/evergreen constants.
    Foliage,
    /// `BlockColors.getColor(state, null, null, tintIndex)` — the block items
    /// vanilla registers against its block colour registry.
    BlockTint,
    /// A fixed colour the jar's registration returns unconditionally (lily pad,
    /// melon/pumpkin stem).
    Constant,
}

/// `tintIndex` gate of one registration: `ItemColor.getColor` answers `-1`
/// (no tint) for the indices it does not own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemTintGate {
    /// Every `tintIndex` reaches the provider (`BlockColors`-backed rules).
    Any,
    /// Only this `tintIndex` reaches the provider (leather `0`, wolf armour and
    /// firework stars `1`, potions `0`).
    Index(u32),
}

impl ItemTintGate {
    /// Whether `tint_index` reaches the provider.
    pub const fn admits(self, tint_index: u32) -> bool {
        match self {
            Self::Any => true,
            Self::Index(index) => index == tint_index,
        }
    }
}

/// One `ItemColors.createDefault` registration, as data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemTintRule {
    /// Namespaced item id this registration covers.
    pub item: String,
    /// Provider implementation.
    pub kind: ItemColorKind,
    /// Indices the provider owns.
    pub gate: ItemTintGate,
    /// `0xAARRGGBB` the provider answers when the stack carries no colour
    /// component (`DyedItemColor.LEATHER_COLOR` for leather, the water potion
    /// colour, the firework fallback, `MapItemColor`'s default, the grass or
    /// foliage default).
    pub default_argb: u32,
    /// Second colour of a two-colour provider (spawn eggs).
    pub highlight_argb: Option<u32>,
}

impl ItemTintRule {
    /// A single-colour rule.
    pub fn new(item: impl Into<String>, kind: ItemColorKind, gate: ItemTintGate, default_argb: u32) -> Self {
        Self {
            item: item.into(),
            kind,
            gate,
            default_argb,
            highlight_argb: None,
        }
    }
}

/// The colour-carrying components one stack brings to a tint query.
///
/// Everything here is replicated component data the caller already holds:
/// `minecraft:dyed_color`, `minecraft:potion_contents`' colour,
/// `minecraft:map_color`, `minecraft:firework_explosion`'s colours and the
/// spawn egg's two entity colours. A field left `None` means the stack has no
/// such component, so the rule's default answers — which is exactly vanilla's
/// `getOrDefault` shape, not an approximation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ItemColorComponents {
    /// `DyedItemColor.rgb` of `minecraft:dyed_color`.
    pub dyed_argb: Option<u32>,
    /// `PotionContents.getColor()` — the caller resolves `custom_color` or the
    /// effect-colour mean, because only it holds the component.
    pub potion_argb: Option<u32>,
    /// `MapItemColor.calculate()` of `minecraft:map_color`.
    pub map_argb: Option<u32>,
    /// `FireworkExplosion.getColors()`.
    pub firework_colors: Vec<u32>,
    /// `SpawnEggItem`'s `(background, highlight)` pair.
    pub spawn_egg_colors: Option<[u32; 2]>,
    /// The block colour provider's answer for a block item's default state.
    pub block_argb: Option<u32>,
}

/// `ItemColors`-equivalent registry: item id → tint provider.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemColors {
    rules: BTreeMap<String, ItemTintRule>,
}

impl ItemColors {
    /// Empty registry: every tint query answers `None` (the no-fact path).
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry pre-filled from rules.
    pub fn with_rules(rules: impl IntoIterator<Item = ItemTintRule>) -> Self {
        let mut colors = Self::new();
        for rule in rules {
            colors.register(rule);
        }
        colors
    }

    /// Register one rule; `false` when a rule for the item already exists
    /// (the jar registers one provider per item id).
    pub fn register(&mut self, rule: ItemTintRule) -> bool {
        if self.rules.contains_key(&rule.item) {
            return false;
        }
        self.rules.insert(rule.item.clone(), rule);
        true
    }

    /// Number of registered item ids.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// `true` when no tint provider is registered.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The rule registered for `item`.
    pub fn rule(&self, item: &str) -> Option<&ItemTintRule> {
        self.rules.get(item)
    }

    /// `ItemColors.getColor(stack, tintIndex)` for `item`, as `0xAARRGGBB`.
    ///
    /// `None` is vanilla's `-1` answer: no provider, or a `tintIndex` the
    /// provider does not own.
    pub fn tint_argb(
        &self,
        item: &str,
        tint_index: u32,
        components: &ItemColorComponents,
    ) -> Option<u32> {
        let rule = self.rules.get(item)?;
        if !rule.gate.admits(tint_index) {
            return None;
        }
        provider_argb(rule, tint_index, components)
    }

    /// [`Self::tint_argb`] as the `[r, g, b]` multiplier a quad's vertex colour
    /// carries.
    pub fn tint_rgb(
        &self,
        item: &str,
        tint_index: u32,
        components: &ItemColorComponents,
    ) -> Option<[u8; 3]> {
        let argb = self.tint_argb(item, tint_index, components)?;
        Some([
            ((argb >> 16) & 0xFF) as u8,
            ((argb >> 8) & 0xFF) as u8,
            (argb & 0xFF) as u8,
        ])
    }

    /// Build the registry from the loader's rows
    /// (`megu_client::visual_facts::ItemColorProviders`).
    ///
    /// The *schema* is the loader's: `client-app/src/visual_facts.rs` is the one
    /// production parser of the graphics artifact, and this crate only owns the
    /// provider algorithms. Two parsers of one section is how a `kind` gets added
    /// at the extractor and silently read as "no tint" by one of them.
    pub fn from_providers(rows: &[ItemColorProvider]) -> Self {
        let mut colors = Self::new();
        for row in rows {
            let kind = match row.kind {
                ItemColorProviderKind::Dyed => ItemColorKind::Dyed,
                ItemColorProviderKind::WolfArmor => ItemColorKind::WolfArmor,
                ItemColorProviderKind::Potion => ItemColorKind::Potion,
                ItemColorProviderKind::SpawnEgg => ItemColorKind::SpawnEgg,
                ItemColorProviderKind::Firework => ItemColorKind::Firework,
                ItemColorProviderKind::Map => ItemColorKind::Map,
                ItemColorProviderKind::Grass => ItemColorKind::Grass,
                ItemColorProviderKind::Foliage => ItemColorKind::Foliage,
                ItemColorProviderKind::BlockTint => ItemColorKind::BlockTint,
                ItemColorProviderKind::Constant => ItemColorKind::Constant,
            };
            let gate = match row.gate {
                None => ItemTintGate::Any,
                Some(index) => ItemTintGate::Index(index),
            };
            for item in &row.items {
                colors.register(ItemTintRule {
                    item: item.clone(),
                    kind,
                    gate,
                    default_argb: row.default_argb,
                    highlight_argb: row.highlight_argb,
                });
            }
        }
        colors
    }

    /// The process-wide facts' registrations.
    ///
    /// An artifact that predates `item_color_providers`, or a host with no
    /// artifact at all, gives the documented no-fact path — an empty registry —
    /// and says so once: untinted item icons must never pass for vanilla's.
    /// Callers with a counter should additionally report [`Self::is_empty`].
    pub fn from_live_facts() -> Self {
        static REPORTED: OnceLock<()> = OnceLock::new();
        let report = |reason: &str| {
            if REPORTED.set(()).is_ok() {
                eprintln!("megu-client-gpu: item colours: {reason}");
            }
        };
        match megu_client::visual_facts::active() {
            Some(facts) if facts.item_color_providers_present() => {
                Self::from_providers(facts.item_color_providers())
            }
            Some(_) => {
                report("the graphics artifact predates item_color_providers; item \
                        icons render untinted until it is regenerated");
                Self::new()
            }
            None => {
                report(megu_client::visual_facts::unavailable_reason()
                    .unwrap_or("no graphics facts; item icons render untinted"));
                Self::new()
            }
        }
    }
}

/// The provider's own answer, after the gate admitted the index.
fn provider_argb(
    rule: &ItemTintRule,
    tint_index: u32,
    components: &ItemColorComponents,
) -> Option<u32> {
    match rule.kind {
        ItemColorKind::Dyed | ItemColorKind::WolfArmor => {
            Some(components.dyed_argb.unwrap_or(rule.default_argb))
        }
        ItemColorKind::Potion => Some(components.potion_argb.unwrap_or(rule.default_argb)),
        ItemColorKind::Map => Some(components.map_argb.unwrap_or(rule.default_argb)),
        ItemColorKind::Firework => Some(
            firework_color_average(&components.firework_colors).unwrap_or(rule.default_argb),
        ),
        // `SpawnEggItem.getColor(tintIndex)`: index 0 is the background, index 1
        // the highlight; no other index has a colour.
        ItemColorKind::SpawnEgg => match tint_index {
            0 => Some(
                components
                    .spawn_egg_colors
                    .map(|colors| colors[0])
                    .unwrap_or(rule.default_argb),
            ),
            1 => components
                .spawn_egg_colors
                .map(|colors| colors[1])
                .or(rule.highlight_argb),
            _ => None,
        },
        ItemColorKind::Grass
        | ItemColorKind::Foliage
        | ItemColorKind::BlockTint
        | ItemColorKind::Constant => Some(components.block_argb.unwrap_or(rule.default_argb)),
    }
}

/// `FireworkExplosion.getColors()`'s per-channel integer mean, `None` when the
/// explosion names no colour (`fhu.e` offsets 0-150 then answer `0xFF8A8A8A`).
fn firework_color_average(colors: &[u32]) -> Option<u32> {
    if colors.is_empty() {
        return None;
    }
    let count = u32::try_from(colors.len()).ok()?;
    let mut red = 0u32;
    let mut green = 0u32;
    let mut blue = 0u32;
    for color in colors {
        red += (color >> 16) & 0xFF;
        green += (color >> 8) & 0xFF;
        blue += color & 0xFF;
    }
    Some(0xFF00_0000 | ((red / count) << 16) | ((green / count) << 8) | (blue / count))
}

// Vanilla's GUI item transform is the block model's `display.gui`:
// `rotation [30, 225, 0]`, `scale 0.625`, `gui_light: side`
// (`assets/minecraft/models/block/block.json`), applied inside
// `GuiGraphics.renderItem`'s `scale(16, -16, 16)`. Projecting the unit cube
// through yaw-then-pitch gives a **2:1** top diamond and a silhouette of
// `√2 × (√2·sin30° + cos30°)` = `1.41421 × 1.57313` model units — taller than
// it is wide — with each vertical edge projecting to `cos30° = 0.86603` model
// units, i.e. `cos30°/√2 = 0.6124` diamond widths.
//
// The icon cell is normalised so the silhouette's taller axis fills it, which
// keeps that aspect instead of forcing the cube into a 1:1 square.
const ISO_COS30: f32 = 0.866_025_4;
/// `√2` model units — the projected width of the cube.
const ISO_DIAMOND_WIDTH: f32 = std::f32::consts::SQRT_2;
/// `√2·sin30° + cos30°` — the projected silhouette height in model units.
const ISO_SILHOUETTE_HEIGHT: f32 = ISO_DIAMOND_WIDTH * 0.5 + ISO_COS30;
/// Model unit → cell fraction: the silhouette height fills the cell.
const ISO_FIT: f32 = 1.0 / ISO_SILHOUETTE_HEIGHT;
/// Half-width of the top diamond: `√2/2` of a model unit, scaled.
const ISO_HALF_DIAGONAL: f32 = ISO_FIT * (ISO_DIAMOND_WIDTH * 0.5);
/// Vertical edge of one side face, in cell fractions.
const ISO_VERTICAL_EDGE: f32 = ISO_FIT * ISO_COS30;
/// `√2/4` of a model unit — the diamond's half height, scaled.
const ISO_HALF_DIAMOND_HEIGHT: f32 = ISO_FIT * (ISO_DIAMOND_WIDTH * 0.25);

/// One of the three faces `ItemDisplayContext.GUI`'s isometric projection
/// shows, named by the block direction whose texture it samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsoFace {
    /// The `+y` (UP) face — the top diamond.
    Top,
    /// The `+x` (vanilla EAST) face, on the icon's left.
    Left,
    /// The `-z` (vanilla NORTH) face, on the icon's right.
    Right,
}

impl IsoFace {
    /// `minecraft_mix_light` value for the face under the GUI item pose.
    ///
    /// Top faces take the full `L0 + L1` sum; the two visible sides take the
    /// `0.651`/`0.400` split `setupGui3DDiffuseLighting`'s matrix produces for
    /// `display.gui = [30, 225, 0]` (see [`ISO_TOP_LIGHT`]).
    pub const fn directional_light(self) -> f32 {
        match self {
            Self::Top => ISO_TOP_LIGHT,
            Self::Left => ISO_LEFT_LIGHT,
            Self::Right => ISO_RIGHT_LIGHT,
        }
    }
}

/// Classify a point in the unit-square icon projection and return the face's
/// local UV. The two visible vertical faces are vanilla's EAST (`+x`) and
/// NORTH (`-z`), whose UVs follow `FaceBakery`'s `u = 1 - z` / `u = 1 - x`
/// with `v = 1 - y`. Shared edges are deterministic: top first, then left,
/// then right.
fn iso_face_uv(x: f32, y: f32) -> Option<(IsoFace, f32, f32)> {
    // `a + c` and `b` are recoverable from the horizontal position alone;
    // `a - c` follows from the vertical position once a face is assumed.
    let sum = (0.5 - x) / ISO_HALF_DIAGONAL;
    let difference = (y - (0.5 - ISO_VERTICAL_EDGE * 0.5)) / ISO_HALF_DIAMOND_HEIGHT;

    let a = 0.5 * (sum + difference);
    let c = 0.5 * (sum - difference);
    if in_unit_range(a + 0.5) && in_unit_range(c + 0.5) {
        return Some((IsoFace::Top, a + 0.5, c + 0.5));
    }

    // EAST face: `x = 1`, so `c = sum - 0.5` and `a - c = 1 - sum`.
    let c = sum - 0.5;
    let b = (0.5 + ISO_HALF_DIAMOND_HEIGHT * (1.0 - sum) - y) / ISO_VERTICAL_EDGE;
    if in_unit_range(c + 0.5) && in_unit_range(b + 0.5) {
        return Some((IsoFace::Left, 0.5 - c, 0.5 - b));
    }

    // NORTH face: `z = 0`, so `a = sum + 0.5` and `a - c = sum + 1`.
    let a = sum + 0.5;
    let b = (0.5 + ISO_HALF_DIAMOND_HEIGHT * (sum + 1.0) - y) / ISO_VERTICAL_EDGE;
    if in_unit_range(a + 0.5) && in_unit_range(b + 0.5) {
        return Some((IsoFace::Right, 0.5 - a, 0.5 - b));
    }

    None
}

fn sample_nearest(sprite: &SpriteRgba<'_>, u: f32, v: f32) -> [u8; 4] {
    let u = u.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let x = ((u * sprite.width as f32) as u32).min(sprite.width - 1);
    let y = ((v * sprite.height as f32) as u32).min(sprite.height - 1);
    let index = (y as usize * sprite.width as usize + x as usize) * 4;
    sprite.rgba[index..index + 4].try_into().unwrap_or([0; 4])
}

fn shade_channel(channel: u8, light: f32, tint_channel: u8) -> u8 {
    (f32::from(channel) * light * (f32::from(tint_channel) / 255.0))
        .round()
        .clamp(0.0, 255.0) as u8
}

fn shade_pixel(pixel: [u8; 4], light: f32, tint: Option<[u8; 3]>) -> [u8; 4] {
    let tint = tint.unwrap_or([255; 3]);
    [
        shade_channel(pixel[0], light, tint[0]),
        shade_channel(pixel[1], light, tint[1]),
        shade_channel(pixel[2], light, tint[2]),
        pixel[3],
    ]
}

/// Software-rasterize a crisp Minecraft-style isometric cube icon.
///
/// `top`, `left`, and `right` are borrowed RGBA sprite views. `out_size` is
/// both width and height of the returned image. The output is tightly packed
/// RGBA8, fully transparent outside the hexagonal cube silhouette. Texel
/// lookup is nearest-neighbor; face lighting is top `1.0`, left `0.651`, and
/// right `0.400` ([`ISO_TOP_LIGHT`]). `top_tint` applies biome/grass-style
/// multiplication before the unit top-face light.
///
/// Invalid sprite views, zero dimensions, and sizes above
/// [`MAX_ISOMETRIC_ICON_SIZE`] yield an empty vector rather than panicking or
/// attempting an unbounded allocation.
pub fn render_isometric_block_icon_rgba(
    top: &SpriteRgba<'_>,
    left: &SpriteRgba<'_>,
    right: &SpriteRgba<'_>,
    out_size: u32,
    top_tint: Option<[u8; 3]>,
) -> Vec<u8> {
    if out_size == 0
        || out_size > MAX_ISOMETRIC_ICON_SIZE
        || !top.is_valid()
        || !left.is_valid()
        || !right.is_valid()
    {
        return Vec::new();
    }
    let Some(out_len) = rgba_len(out_size, out_size) else {
        return Vec::new();
    };
    let mut out = vec![0u8; out_len];
    let size = out_size as f32;

    for y in 0..out_size {
        for x in 0..out_size {
            let nx = (x as f32 + 0.5) / size;
            let ny = (y as f32 + 0.5) / size;
            let Some((face, u, v)) = iso_face_uv(nx, ny) else {
                continue;
            };
            let (sprite, light, tint) = match face {
                IsoFace::Top => (top, ISO_TOP_LIGHT, top_tint),
                IsoFace::Left => (left, ISO_LEFT_LIGHT, None),
                IsoFace::Right => (right, ISO_RIGHT_LIGHT, None),
            };
            let pixel = shade_pixel(sample_nearest(sprite, u, v), light, tint);
            let out_index = (y as usize * out_size as usize + x as usize) * 4;
            out[out_index..out_index + 4].copy_from_slice(&pixel);
        }
    }
    out
}

/// Generate isometric inventory icons for a deterministic block sprite map.
///
/// The input maps a block/item name to `(top, side, optional_top_tint)`. The
/// same side sprite is used for both visible vertical faces, while the two
/// faces still receive their different directional lighting. Entries whose
/// sprites are invalid are omitted. Output keys are unchanged so callers can
/// replace only the cube-block entries in a larger item icon atlas.
pub fn upgrade_item_icon_atlas_with_3d_blocks<'a>(
    block_sprites: &BTreeMap<String, (SpriteRgba<'a>, SpriteRgba<'a>, Option<[u8; 3]>)>,
    out_size: u32,
) -> BTreeMap<String, Vec<u8>> {
    block_sprites
        .iter()
        .filter_map(|(name, (top, side, top_tint))| {
            let rgba = render_isometric_block_icon_rgba(top, side, side, out_size, *top_tint);
            (!rgba.is_empty()).then(|| (name.clone(), rgba))
        })
        .collect()
}

/// Top, left, right, optional side-overlay sprite, and optional top tint for
/// one distinct-face isometric block icon.
pub type IsometricFaceSprites<'a> = (
    SpriteRgba<'a>,
    SpriteRgba<'a>,
    SpriteRgba<'a>,
    Option<SpriteRgba<'a>>,
    Option<[u8; 3]>,
);

/// Generate isometric icons when the two visible vertical faces have distinct
/// sprites. `side_overlay` is alpha-composited over both vertical faces before
/// lighting, matching side-overlay block sprites such as grass while keeping
/// the legacy single-side entry point intact.
pub fn upgrade_item_icon_atlas_with_3d_block_faces<'a>(
    block_sprites: &BTreeMap<String, IsometricFaceSprites<'a>>,
    out_size: u32,
) -> BTreeMap<String, Vec<u8>> {
    block_sprites
        .iter()
        .filter_map(|(name, (top, left, right, side_overlay, top_tint))| {
            let rgba = if let Some(overlay) = side_overlay {
                let left_composited = composite_sprite_overlay_rgba(left, overlay);
                let right_composited = composite_sprite_overlay_rgba(right, overlay);
                let left_sprite = SpriteRgba::new(left.width, left.height, &left_composited);
                let right_sprite = SpriteRgba::new(right.width, right.height, &right_composited);
                render_isometric_block_icon_rgba(
                    top,
                    &left_sprite,
                    &right_sprite,
                    out_size,
                    *top_tint,
                )
            } else {
                render_isometric_block_icon_rgba(top, left, right, out_size, *top_tint)
            };
            (!rgba.is_empty()).then(|| (name.clone(), rgba))
        })
        .collect()
}

fn composite_sprite_overlay_rgba(base: &SpriteRgba<'_>, overlay: &SpriteRgba<'_>) -> Vec<u8> {
    composite_tinted_overlay_rgba(base, overlay, None)
}

/// Alpha-composite `overlay` onto `base` with an optional `ItemColors` tint on
/// the overlay.
///
/// The GUI isometric icon of a `grass_block` is one cube element whose side
/// faces carry `block/grass_block_side` plus a second full-cube element whose
/// side faces carry the cut-out `block/grass_block_side_overlay` at
/// `tintindex: 0` — the biome grass colour. Tinting the overlay before
/// compositing is what makes the icon's side band green instead of white,
/// matching `ItemRenderer.renderModelLists`, which multiplies each quad's
/// `ItemColors` answer into that quad's vertex colour.
pub fn composite_tinted_overlay_rgba(
    base: &SpriteRgba<'_>,
    overlay: &SpriteRgba<'_>,
    tint: Option<[u8; 3]>,
) -> Vec<u8> {
    if !base.is_valid() || !overlay.is_valid() {
        return base.rgba.to_vec();
    }
    let tint = tint.unwrap_or([255; 3]);
    let mut out = base.rgba.to_vec();
    for y in 0..base.height {
        for x in 0..base.width {
            let u = (x as f32 + 0.5) / base.width as f32;
            let v = (y as f32 + 0.5) / base.height as f32;
            let over = sample_nearest(overlay, u, v);
            let index = (y as usize * base.width as usize + x as usize) * 4;
            let alpha = f32::from(over[3]) / 255.0;
            for channel in 0..3 {
                let tinted = f32::from(over[channel]) * f32::from(tint[channel]) / 255.0;
                out[index + channel] = (tinted * alpha
                    + f32::from(out[index + channel]) * (1.0 - alpha))
                    .round() as u8;
            }
            out[index + 3] = out[index + 3].max(over[3]);
        }
    }
    out
}

/// Parameters controlling the vanilla 2D item-icon enchantment-glint (foil)
/// pass (`RenderType.glint()` / `GLINT_TEXTURING(8.0f)`).
///
/// The caller supplies `elapsed_millis` from its monotonic frame clock (vanilla
/// `Util.getMillis()`); this module never reads wall-clock time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemFoilParams {
    /// Monotonic milliseconds (`Util.getMillis()`).
    pub elapsed_millis: u64,
    /// `Options.glintSpeed` (vanilla default `0.5`).
    pub glint_speed: f32,
    /// `Options.glintStrength` (vanilla default `0.75`).
    pub glint_strength: f32,
}

impl Default for ItemFoilParams {
    fn default() -> Self {
        Self {
            elapsed_millis: 0,
            glint_speed: DEFAULT_GLINT_SPEED,
            glint_strength: DEFAULT_GLINT_STRENGTH,
        }
    }
}

impl ItemFoilParams {
    /// Default vanilla speed and strength at `elapsed_millis`.
    pub const fn new(elapsed_millis: u64) -> Self {
        Self {
            elapsed_millis,
            glint_speed: DEFAULT_GLINT_SPEED,
            glint_strength: DEFAULT_GLINT_STRENGTH,
        }
    }

    /// Explicit `Options.glintSpeed` and `Options.glintStrength` at
    /// `elapsed_millis`.
    pub const fn with_options(elapsed_millis: u64, glint_speed: f32, glint_strength: f32) -> Self {
        Self {
            elapsed_millis,
            glint_speed,
            glint_strength,
        }
    }
}

/// Bilinear repeating lookup of a raw gamma glint sheet (`TextureStateShard`
/// with `blur = true`, `mipmap = false`, `GL_REPEAT`).
fn sample_glint_bilinear(glint: &SpriteRgba<'_>, u: f32, v: f32) -> [f32; 4] {
    let w = glint.width as usize;
    let h = glint.height as usize;
    let fu = u.rem_euclid(1.0) * w as f32 - 0.5;
    let fv = v.rem_euclid(1.0) * h as f32 - 0.5;
    let x0 = fu.floor() as isize;
    let y0 = fv.floor() as isize;
    let tx = fu - x0 as f32;
    let ty = fv - y0 as f32;
    let ix0 = x0.rem_euclid(w as isize) as usize;
    let iy0 = y0.rem_euclid(h as isize) as usize;
    let ix1 = (ix0 + 1) % w;
    let iy1 = (iy0 + 1) % h;

    let read = |x: usize, y: usize| -> [f32; 4] {
        let base = (y * w + x) * 4;
        let Some(px) = glint.rgba.get(base..base + 4) else {
            return [0.0; 4];
        };
        [
            f32::from(px[0]) / 255.0,
            f32::from(px[1]) / 255.0,
            f32::from(px[2]) / 255.0,
            f32::from(px[3]) / 255.0,
        ]
    };

    let c00 = read(ix0, iy0);
    let c10 = read(ix1, iy0);
    let c01 = read(ix0, iy1);
    let c11 = read(ix1, iy1);
    let mut out = [0.0f32; 4];
    for ch in 0..4 {
        let top = c00[ch] * (1.0 - tx) + c10[ch] * tx;
        let bottom = c01[ch] * (1.0 - tx) + c11[ch] * tx;
        out[ch] = top * (1.0 - ty) + bottom * ty;
    }
    out
}

/// Apply vanilla's 2D item enchantment-glint (foil) pass over a decoded RGBA8
/// item icon in CPU memory.
///
/// The UV matrix (`GLINT_TEXTURING(8.0f)`, 10° roll, `(-f, f1)` scroll) and
/// display-space blend (`clamp(base + (texel * fade)^2, 0, 1)`, alpha untouched)
/// come directly from [`megu_client_mesh::glint`]. Transparent icon texels
/// (`alpha == 0`) remain untouched so the foil stays masked to the item
/// silhouette, and glint texels with `alpha < GLINT_DISCARD_ALPHA` are discarded
/// per `rendertype_glint.fsh`.
///
/// Invalid icon views return an empty vector; an invalid glint sheet or zero
/// strength returns a verbatim copy of `icon`.
pub fn apply_item_foil_rgba(
    icon: &SpriteRgba<'_>,
    glint: &SpriteRgba<'_>,
    params: ItemFoilParams,
) -> Vec<u8> {
    if !icon.is_valid() {
        return Vec::new();
    }
    let fade = glint_fade(glint_strength_or_default(params.glint_strength), 1.0);
    if !glint.is_valid() || fade <= 0.0 {
        return icon.rgba.to_vec();
    }
    let scroll = glint_scroll(
        params.elapsed_millis,
        glint_speed_or_default(params.glint_speed),
    );
    let scale = GlintVariant::Item.scale();
    let width = icon.width as f32;
    let height = icon.height as f32;
    let mut out = icon.rgba.to_vec();

    for y in 0..icon.height {
        let v = (y as f32 + 0.5) / height;
        for x in 0..icon.width {
            let index = (y as usize * icon.width as usize + x as usize) * 4;
            if out[index + 3] == 0 {
                continue;
            }
            let u = (x as f32 + 0.5) / width;
            let [gu, gv] = glint_uv([u, v], scroll, scale);
            let texel = sample_glint_bilinear(glint, gu, gv);
            if texel[3] < GLINT_DISCARD_ALPHA {
                continue;
            }
            let base_srgb = [
                f32::from(out[index]) / 255.0,
                f32::from(out[index + 1]) / 255.0,
                f32::from(out[index + 2]) / 255.0,
            ];
            let lifted = glint_composite(base_srgb, [texel[0], texel[1], texel[2]], fade);
            for ch in 0..3 {
                out[index + ch] = (lifted[ch] * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Composite a stack of 2D `item/generated` sprite layers (`(sprite, tint)`)
/// into a square `out_size × out_size` RGBA8 icon and optionally run the
/// vanilla enchantment-glint (foil) pass over the result.
///
/// Layers are sampled nearest-neighbor in order (`layer0`, `layer1`, ...) with
/// Porter-Duff source-over compositing and per-layer `ItemColors` tinting.
/// Invalid sizes (`0` or `> MAX_ISOMETRIC_ICON_SIZE`) or a layer list with no
/// valid sprites yield an empty vector.
pub fn render_2d_item_icon_rgba(
    layers: &[(&SpriteRgba<'_>, Option<[u8; 3]>)],
    out_size: u32,
    foil: Option<(&SpriteRgba<'_>, ItemFoilParams)>,
) -> Vec<u8> {
    if out_size == 0 || out_size > MAX_ISOMETRIC_ICON_SIZE || layers.is_empty() {
        return Vec::new();
    }
    let Some(out_len) = rgba_len(out_size, out_size) else {
        return Vec::new();
    };
    if !layers.iter().any(|(sprite, _)| sprite.is_valid()) {
        return Vec::new();
    }
    let mut out = vec![0u8; out_len];
    let size = out_size as f32;

    for (sprite, tint) in layers {
        if !sprite.is_valid() {
            continue;
        }
        let tint = tint.unwrap_or([255; 3]);
        for y in 0..out_size {
            let v = (y as f32 + 0.5) / size;
            for x in 0..out_size {
                let u = (x as f32 + 0.5) / size;
                let sampled = sample_nearest(sprite, u, v);
                if sampled[3] == 0 {
                    continue;
                }
                let index = (y as usize * out_size as usize + x as usize) * 4;
                let src_a = f32::from(sampled[3]) / 255.0;
                let dst_a = f32::from(out[index + 3]) / 255.0;
                let out_a = src_a + dst_a * (1.0 - src_a);
                if out_a <= 0.0 {
                    continue;
                }
                for ch in 0..3 {
                    let src_c = f32::from(sampled[ch]) * f32::from(tint[ch]) / 255.0;
                    let dst_c = f32::from(out[index + ch]);
                    let blended = (src_c * src_a + dst_c * dst_a * (1.0 - src_a)) / out_a;
                    out[index + ch] = blended.round().clamp(0.0, 255.0) as u8;
                }
                out[index + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    match foil {
        Some((glint, params)) => {
            let icon = SpriteRgba::new(out_size, out_size, &out);
            apply_item_foil_rgba(&icon, glint, params)
        }
        None => out,
    }
}

fn valid_window_icon(icon: &WindowIconRgba) -> bool {
    rgba_len(icon.width, icon.height) == Some(icon.rgba.len())
}

/// Pick the preferred official window icon and build a `winit` icon.
///
/// Square 32×32, 48×48, then 128×128 assets are preferred in that order
/// (covering the common taskbar, alt-tab, and high-DPI cases). If none is
/// available, the largest valid decoded icon is used. Malformed byte lengths
/// are skipped and a total absence yields `None`.
pub fn build_winit_window_icon(extras: &VanillaOfficialExtras) -> Option<winit::window::Icon> {
    for size in [32, 48, 128] {
        if let Some(icon) = extras
            .window_icons
            .iter()
            .filter(|icon| valid_window_icon(icon))
            .find(|icon| icon.width == size && icon.height == size)
        {
            if let Ok(built) =
                winit::window::Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height)
            {
                return Some(built);
            }
        }
    }
    extras
        .window_icons
        .iter()
        .filter(|icon| valid_window_icon(icon))
        .max_by_key(|icon| u64::from(icon.width) * u64::from(icon.height))
        .and_then(|icon| {
            winit::window::Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height).ok()
        })
}

/// Return canonical tuples for Vanilla's official built-in resource packs.
///
/// `programmer_art` is emitted before `high_contrast` when both are present;
/// absent entries are omitted. The path is the already hash-resolved object in
/// the user's assets store retained by [`VanillaOfficialExtras`].
pub fn discover_official_builtin_packs(
    extras: &VanillaOfficialExtras,
) -> Vec<(String, String, PathBuf)> {
    ["programmer_art", "high_contrast"]
        .into_iter()
        .filter_map(|wanted| {
            extras
                .builtin_resource_packs
                .iter()
                .find(|pack| pack.id.strip_prefix("minecraft:").unwrap_or(&pack.id) == wanted)
                .map(|pack| {
                    (
                        pack.id.clone(),
                        pack.display_name.clone(),
                        pack.object_path.clone(),
                    )
                })
        })
        .collect()
}

fn normalized_text_lines(text: &str) -> Vec<String> {
    let mut lines = text.lines().map(str::to_owned).collect::<Vec<_>>();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines
}

fn append_credit_block(lines: &mut Vec<String>, mut block: Vec<String>) {
    while block.first().is_some_and(|line| line.trim().is_empty()) {
        block.remove(0);
    }
    while block.last().is_some_and(|line| line.trim().is_empty()) {
        block.pop();
    }
    if block.is_empty() {
        return;
    }
    if !lines.is_empty() && lines.last().is_some_and(|line| !line.is_empty()) {
        lines.push(String::new());
    }
    lines.extend(block);
}

/// Merge the end poem, structured `credits.json`, and post-credits text into
/// the line stream consumed by `EndCreditsState`.
///
/// Each nonempty block appears in Vanilla order: `end.txt`, structured credit
/// sections/disciplines/names, then `postcredits.txt`. Outer blank lines are
/// normalized and exactly one separator is inserted between blocks so missing
/// or resource-pack-supplied text cannot concatenate unrelated lines.
pub fn merged_end_credits_lines(
    texts: &VanillaTextsAndFonts,
    extras: &VanillaOfficialExtras,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(end) = texts.end_text.as_deref() {
        append_credit_block(&mut lines, normalized_text_lines(end));
    }
    append_credit_block(&mut lines, extras.credits_lines());
    if let Some(postcredits) = texts.postcredits_text.as_deref() {
        append_credit_block(&mut lines, normalized_text_lines(postcredits));
    }
    lines
}

// ---------------------------------------------------------------------------
// IR-1 / IR-4: vanilla `display` transforms for GUI and third-person hands
// ---------------------------------------------------------------------------

/// `assets/minecraft/models/block/block.json`'s `display.gui`, inherited by
/// every block item and `block/*` model: `ItemRenderer.render` applies it for
/// `ItemDisplayContext.GUI` inside `GuiGraphics.renderItem`'s
/// `scale(16, -16, 16)`, which is the projection the icon round-trip tests invert.
pub const GUI_BLOCK_DISPLAY: ItemDisplayTransform = ItemDisplayTransform {
    rotation_degrees: [30.0, 225.0, 0.0],
    translation_blocks: [0.0; 3],
    scale: [0.625; 3],
};

/// `block/block`'s `display.thirdperson_righthand` — the transform every
/// block item inherits for `ItemDisplayContext.THIRD_PERSON_RIGHT_HAND`.
/// `block/block` sets no `thirdperson_lefthand`, so vanilla's
/// `ItemTransforms` lefthand fallback reuses this entry and
/// [`ItemDisplayTransform::for_hand`] performs the left-hand mirroring.
pub const BLOCK_THIRD_PERSON_RIGHT_HAND: ItemDisplayTransform = ItemDisplayTransform {
    rotation_degrees: [75.0, 45.0, 0.0],
    // JSON `translation [0, 2.5, 0]` is in sixteenths of a block.
    translation_blocks: [0.0, 2.5 / MODEL_UNITS_PER_BLOCK, 0.0],
    scale: [0.375; 3],
};

/// `ItemTransforms.getTransform` for `THIRD_PERSON_RIGHT_HAND` /
/// `THIRD_PERSON_LEFT_HAND`, ready for entity staging (`ItemInHandLayer`).
///
/// `right`/`left` are the model JSON's `display.thirdperson_righthand` /
/// `display.thirdperson_lefthand` entries (`None` when unset). A missing
/// lefthand entry falls back to the righthand one — vanilla fills
/// `thirdPersonLeftHand` from `thirdPersonRightHand` when the deserializer
/// leaves it `NO_TRANSFORM` — and [`ItemDisplayTransform::for_hand`] applies
/// `ItemTransform.apply`'s left-hand negation of `translation.x`,
/// `rotation.y` and `rotation.z`. The result is the `translate` /
/// `rotationXYZ` / `scale` triple `ItemRenderer.render` pushes after the
/// caller's own arm-pose ops and before its `translate(-0.5, -0.5, -0.5)`.
pub fn third_person_hand_pose(
    right: Option<ItemDisplayTransform>,
    left: Option<ItemDisplayTransform>,
    left_hand: bool,
) -> Option<ItemDisplayPose> {
    let transform = if left_hand { left.or(right) } else { right };
    transform.map(|transform| transform.for_hand(left_hand))
}

// ---------------------------------------------------------------------------
// IR-2: `builtin/entity` item geometry (`BlockEntityWithoutLevelRenderer`)
// ---------------------------------------------------------------------------
//
// Vanilla routes these items to `BlockEntityWithoutLevelRenderer.renderByItem`
// whenever the baked model's parent chain reaches `minecraft:builtin/entity`
// (`HeldItemModel::block_entity_model` already carries that fact). The render
// path is `ItemRenderer.render` → `display` transform →
// `translate(-0.5, -0.5, -0.5)` → `renderByItem`, so the quads below are
// emitted in *model space*: block units, y-up, after each renderer's own pose
// ops but before that centring translate and the display transform — the same
// space `HeldModelBox` uses in the first-person pass.

/// One face of a `ModelPart.Cube`, named by vanilla `Direction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityFace {
    /// `Direction.DOWN` (`-y`).
    Down,
    /// `Direction.UP` (`+y`).
    Up,
    /// `Direction.WEST` (`-x`).
    West,
    /// `Direction.NORTH` (`-z`).
    North,
    /// `Direction.EAST` (`+x`).
    East,
    /// `Direction.SOUTH` (`+z`).
    South,
}

impl EntityFace {
    /// All six faces, in `ModelPart.Cube`'s polygon emission order.
    pub const ALL: [Self; 6] = [
        Self::Down,
        Self::Up,
        Self::West,
        Self::North,
        Self::East,
        Self::South,
    ];
}

/// One textured quad of a `builtin/entity` item model.
///
/// `corners` are four vertices in outward order (the same winding
/// `ModelPart.Cube.compile` emits), in block units, y-up, in the model space
/// described above. `uv` holds the matching per-corner texture coordinates,
/// normalised into `texture` — the sprite id under `textures/` that the
/// vanilla `Material` resolves (e.g. `entity/chest/normal` on the chest atlas,
/// `entity/trident` as a plain entity texture). The caller maps the sprite id
/// to its atlas the way `Sheets`/`ModelBakery` do.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityQuad<'a> {
    /// Four corners, CCW outward, block units.
    pub corners: [[f32; 3]; 4],
    /// Per-corner UVs, normalised `0..=1` into `texture`.
    pub uv: [[f32; 2]; 4],
    /// Sprite id the quad samples.
    pub texture: Cow<'a, str>,
}

/// Affine pose in block units, mirroring `PoseStack`'s
/// translate / `mulPose(Axis.*)` / `scale` call order.
#[derive(Clone, Copy, Debug, PartialEq)]
struct EntityPose {
    /// `point' = basis * point + offset`, row-major.
    basis: [[f32; 3]; 3],
    offset: [f32; 3],
}

impl EntityPose {
    const IDENTITY: Self = Self {
        basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        offset: [0.0; 3],
    };

    /// `poseStack.translate`: the offset moves along the current basis.
    fn translate(self, t: [f32; 3]) -> Self {
        let mut out = self;
        for (value, row) in out.offset.iter_mut().zip(self.basis) {
            *value += row[0] * t[0] + row[1] * t[1] + row[2] * t[2];
        }
        out
    }

    /// `poseStack.scale`: scales the basis columns.
    fn scale(self, s: [f32; 3]) -> Self {
        let mut out = self;
        for row in &mut out.basis {
            for (value, factor) in row.iter_mut().zip(s) {
                *value *= factor;
            }
        }
        out
    }

    /// `poseStack.mulPose(Axis.XP/Y Rotations)`: right-multiplies the basis.
    fn rotate_axis(self, axis: usize, angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        let rot = match axis {
            0 => [[1.0, 0.0, 0.0], [0.0, cos, -sin], [0.0, sin, cos]],
            1 => [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
            _ => [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]],
        };
        let mut out = self;
        out.basis = mul3(self.basis, rot);
        out
    }

    /// `ModelPart.translateAndRotate`'s rotation: JOML
    /// `Quaternionf.rotationZYX(z, y, x)` is the matrix `Rz·Ry·Rx`
    /// (verified against `joml-1.10.5` bytecode), so the ops push Z, then Y,
    /// then X.
    fn rotation_zyx(self, z: f32, y: f32, x: f32) -> Self {
        self.rotate_axis(2, z).rotate_axis(1, y).rotate_axis(0, x)
    }

    fn transform_point(self, p: [f32; 3]) -> [f32; 3] {
        let mut out = self.offset;
        for (value, row) in out.iter_mut().zip(self.basis) {
            *value += row[0] * p[0] + row[1] * p[1] + row[2] * p[2];
        }
        out
    }
}

fn mul3(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, value) in row.iter_mut().enumerate() {
            *value = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

/// `ModelPart.Cube` parameter set: `texOffs`, `addBox` origin/size, optional
/// `CubeDeformation` grow and `mirror`, and the visible-face set. All
/// coordinates are texture pixels, y-up — the units `CubeListBuilder` stores.
#[derive(Clone, Copy, Debug)]
struct EntityCubeSpec {
    tex_u: f32,
    tex_v: f32,
    origin: [f32; 3],
    size: [f32; 3],
    grow: [f32; 3],
    mirror: bool,
    faces: &'static [EntityFace],
}

impl EntityCubeSpec {
    /// `CubeListBuilder.create().texOffs(u, v).addBox(x, y, z, w, h, d)`.
    const fn new(
        tex_u: f32,
        tex_v: f32,
        origin: [f32; 3],
        size: [f32; 3],
        faces: &'static [EntityFace],
    ) -> Self {
        Self {
            tex_u,
            tex_v,
            origin,
            size,
            grow: [0.0; 3],
            mirror: false,
            faces,
        }
    }

    const fn grown(mut self, grow: f32) -> Self {
        self.grow = [grow; 3];
        self
    }

    const fn mirrored(mut self) -> Self {
        self.mirror = true;
        self
    }
}

/// Corner table of `ModelPart.Cube`: the eight `Vertex` positions in pixel
/// space after grow and the mirror `x` swap, indexed as
/// `v19..v26` in `Cube`'s constructor.
fn cube_corners(spec: &EntityCubeSpec) -> [[f32; 3]; 8] {
    let [ox, oy, oz] = spec.origin;
    let [w, h, d] = spec.size;
    let [gx, gy, gz] = spec.grow;
    let (x0, x1) = if spec.mirror {
        (ox + w + gx, ox - gx)
    } else {
        (ox - gx, ox + w + gx)
    };
    let y0 = oy - gy;
    let y1 = oy + h + gy;
    let z0 = oz - gz;
    let z1 = oz + d + gz;
    [
        [x0, y0, z0],
        [x1, y0, z0],
        [x1, y1, z0],
        [x0, y1, z0],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [x0, y1, z1],
    ]
}

/// One `ModelPart.Cube` polygon: the cube corner indices it visits in polygon
/// order, and the texel-space `(u, v)` rect each corner takes.
type CubeFaceEntry = (&'static [usize], [(f32, f32); 4]);

/// Per-face vertex order and texel-space UV rect, transcribed from
/// `ModelPart.Cube`'s constructor: `u` runs `tex_u + depth` columns then two
/// `width` columns, `v` runs `tex_v + depth` then `height` rows. Each entry is
/// `(corner indices, [(u, v); 4])` in polygon order — `Polygon`'s remap makes
/// vertex `i` take `(u_hi, v_lo)`, `(u_lo, v_lo)`, `(u_lo, v_hi)`,
/// `(u_hi, v_hi)` of its rect.
fn cube_face_table(spec: &EntityCubeSpec) -> [CubeFaceEntry; 6] {
    let u = spec.tex_u;
    let v = spec.tex_v;
    let w = spec.size[0];
    let h = spec.size[1];
    let d = spec.size[2];
    [
        // DOWN:  [v24, v23, v19, v20]
        (
            &[5, 4, 0, 1],
            [(u + d + w, v), (u + d, v), (u + d, v + d), (u + d + w, v + d)],
        ),
        // UP:    [v21, v22, v26, v25]
        (
            &[2, 3, 7, 6],
            [
                (u + d + 2.0 * w, v + d),
                (u + d + w, v + d),
                (u + d + w, v),
                (u + d + 2.0 * w, v),
            ],
        ),
        // WEST:  [v19, v23, v26, v22]
        (
            &[0, 4, 7, 3],
            [
                (u + d, v + d),
                (u, v + d),
                (u, v + d + h),
                (u + d, v + d + h),
            ],
        ),
        // NORTH: [v20, v19, v22, v21]
        (
            &[1, 0, 3, 2],
            [
                (u + d + w, v + d),
                (u + d, v + d),
                (u + d, v + d + h),
                (u + d + w, v + d + h),
            ],
        ),
        // EAST:  [v24, v20, v21, v25]
        (
            &[5, 1, 2, 6],
            [
                (u + 2.0 * d + w, v + d),
                (u + d + w, v + d),
                (u + d + w, v + d + h),
                (u + 2.0 * d + w, v + d + h),
            ],
        ),
        // SOUTH: [v23, v24, v25, v26]
        (
            &[4, 5, 6, 7],
            [
                (u + 2.0 * d + 2.0 * w, v + d),
                (u + 2.0 * d + w, v + d),
                (u + 2.0 * d + w, v + d + h),
                (u + 2.0 * d + 2.0 * w, v + d + h),
            ],
        ),
    ]
}

/// Emit one `ModelPart.Cube` under `pose`, in vanilla polygon order.
fn push_cube_quads<'a>(
    out: &mut Vec<EntityQuad<'a>>,
    pose: EntityPose,
    texture: Cow<'a, str>,
    tex_w: f32,
    tex_h: f32,
    spec: &EntityCubeSpec,
) {
    let corners = cube_corners(spec);
    let faces = cube_face_table(spec);
    let order = [
        EntityFace::Down,
        EntityFace::Up,
        EntityFace::West,
        EntityFace::North,
        EntityFace::East,
        EntityFace::South,
    ];
    for (slot, face) in order.iter().enumerate() {
        if !spec.faces.contains(face) {
            continue;
        }
        let (indices, uvs) = faces[slot];
        // `Polygon`'s mirror flag reverses the `Vertex` array after UVs are
        // remapped, and each `Vertex` carries its own `(u, v)` — so the UV
        // slot reverses together with the corner, keeping position↔UV pairs
        // intact. Normals are not emitted, so only the winding matters.
        let mut order_idx = [indices[0], indices[1], indices[2], indices[3]];
        if spec.mirror {
            order_idx.reverse();
        }
        let mut quad = EntityQuad {
            corners: [[0.0; 3]; 4],
            uv: [[0.0; 2]; 4],
            texture: texture.clone(),
        };
        for (i, &corner) in order_idx.iter().enumerate() {
            let uv_index = if spec.mirror { 3 - i } else { i };
            quad.corners[i] = pose.transform_point([
                corners[corner][0] / MODEL_UNITS_PER_BLOCK,
                corners[corner][1] / MODEL_UNITS_PER_BLOCK,
                corners[corner][2] / MODEL_UNITS_PER_BLOCK,
            ]);
            quad.uv[i] = [uvs[uv_index].0 / tex_w, uvs[uv_index].1 / tex_h];
        }
        out.push(quad);
    }
}

/// `ModelPart.translateAndRotate` applied on top of the renderer pose:
/// pixel offset, `rotationZYX`, then scale — the same post-multiplied ops
/// vanilla runs on the current `PoseStack` top.
fn part_pose(
    parent: EntityPose,
    offset_px: [f32; 3],
    rot_zyx: [f32; 3],
    scale: [f32; 3],
) -> EntityPose {
    parent
        .translate([
            offset_px[0] / MODEL_UNITS_PER_BLOCK,
            offset_px[1] / MODEL_UNITS_PER_BLOCK,
            offset_px[2] / MODEL_UNITS_PER_BLOCK,
        ])
        .rotation_zyx(rot_zyx[2], rot_zyx[1], rot_zyx[0])
        .scale(scale)
}

/// `ShieldModel` + `BlockEntityWithoutLevelRenderer`'s shield branch:
/// `scale(1, -1, -1)`, handle quads first, then the plate (or its banner
/// pattern layers, which share the plate geometry). `patterned` selects
/// `ModelBakery.NO_PATTERN_SHIELD` vs `SHIELD_BASE`.
pub fn shield_entity_mesh(patterned: bool) -> Vec<EntityQuad<'static>> {
    let mut out = Vec::new();
    let pose = EntityPose::IDENTITY.scale([1.0, -1.0, -1.0]);
    let texture: Cow<'static, str> = Cow::Borrowed(if patterned {
        "entity/shield_base"
    } else {
        "entity/shield_base_nopattern"
    });
    // Vanilla renders `handle` before `plate`/`renderPatterns`.
    push_cube_quads(
        &mut out,
        pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(26.0, 0.0, [-1.0, -3.0, -1.0], [2.0, 6.0, 6.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        pose,
        texture,
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 0.0, [-6.0, -11.0, -2.0], [12.0, 22.0, 1.0], &EntityFace::ALL),
    );
    out
}

/// `TridentModel` + the trident branch: `scale(1, -1, -1)`, then the `pole`
/// part and its `base`, `left_spike`, `middle_spike`, `right_spike` children
/// in `PartDefinition` insertion order. `right_spike` is the mirrored cube.
pub fn trident_entity_mesh() -> Vec<EntityQuad<'static>> {
    let mut out = Vec::new();
    let pose = EntityPose::IDENTITY.scale([1.0, -1.0, -1.0]);
    push_cube_quads(
        &mut out,
        pose,
        Cow::Borrowed("entity/trident"),
        32.0,
        32.0,
        &EntityCubeSpec::new(0.0, 6.0, [-0.5, 2.0, -0.5], [1.0, 25.0, 1.0], &EntityFace::ALL),
    );
    for spec in [
        EntityCubeSpec::new(4.0, 0.0, [-1.5, 0.0, -0.5], [3.0, 2.0, 1.0], &EntityFace::ALL),
        EntityCubeSpec::new(4.0, 3.0, [-2.5, -3.0, -0.5], [1.0, 4.0, 1.0], &EntityFace::ALL),
        EntityCubeSpec::new(0.0, 0.0, [-0.5, -4.0, -0.5], [1.0, 4.0, 1.0], &EntityFace::ALL),
        EntityCubeSpec::new(4.0, 3.0, [1.5, -3.0, -0.5], [1.0, 4.0, 1.0], &EntityFace::ALL).mirrored(),
    ] {
        push_cube_quads(&mut out, pose, Cow::Borrowed("entity/trident"), 32.0, 32.0, &spec);
    }
    out
}

/// Which `Sheets.chooseMaterial` chest texture an item renders with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChestKind {
    /// `minecraft:chest` → `entity/chest/normal`.
    Normal,
    /// `minecraft:trapped_chest` → `entity/chest/trapped`.
    Trapped,
    /// `minecraft:ender_chest` → `entity/chest/ender`.
    Ender,
}

impl ChestKind {
    fn texture(self) -> &'static str {
        match self {
            Self::Normal => "entity/chest/normal",
            Self::Trapped => "entity/chest/trapped",
            Self::Ender => "entity/chest/ender",
        }
    }
}

/// `ChestRenderer.createSingleBodyLayer` + the item path of `ChestRenderer.render`:
/// a fresh `ChestBlockEntity` has no level, so `FACING` defaults to `SOUTH`
/// (`toYRot = 0`, the `YP` rotation is a no-op) and the lid openness is `0`
/// (`xRot = 0`), leaving `bottom`, `lid` and `lock` at their rest poses.
pub fn chest_entity_mesh(kind: ChestKind) -> Vec<EntityQuad<'static>> {
    let mut out = Vec::new();
    // translate(0.5,0.5,0.5); mulPose(YP.rotationDegrees(-0)); translate(-0.5,-0.5,-0.5)
    // — the three ops cancel exactly for `SOUTH`, so the pose stays identity.
    let pose = EntityPose::IDENTITY;
    let texture = Cow::Borrowed(kind.texture());
    push_cube_quads(
        &mut out,
        pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 19.0, [1.0, 0.0, 1.0], [14.0, 10.0, 14.0], &EntityFace::ALL),
    );
    let lid_pose = part_pose(pose, [0.0, 9.0, 1.0], [0.0; 3], [1.0; 3]);
    push_cube_quads(
        &mut out,
        lid_pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 0.0, [1.0, 0.0, 0.0], [14.0, 5.0, 14.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        lid_pose,
        texture,
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 0.0, [7.0, -2.0, 14.0], [2.0, 4.0, 1.0], &EntityFace::ALL),
    );
    out
}

/// `ShulkerBoxRenderer.render` + `ShulkerModel.createBodyLayer` for an item:
/// no level means `FACING = UP` (`Direction.UP.getRotation()` is identity),
/// `getProgress` is `0`, so the lid sits at its `PartPose.offset(0, 24, 0)`
/// rest with `yRot = 0`. `color` is the `DyeColor` name (`None` for the
/// undyed `shulker_box`, which uses `entity/shulker/shulker`).
pub fn shulker_box_entity_mesh(color: Option<&str>) -> Vec<EntityQuad<'static>> {
    let mut out = Vec::new();
    let texture: Cow<'static, str> = match color {
        Some(color) => Cow::Owned(format!("entity/shulker/shulker_{color}")),
        None => Cow::Borrowed("entity/shulker/shulker"),
    };
    // translate(.5,.5,.5); scale(.9995); mulPose(UP rotation = I);
    // scale(1,-1,-1); translate(0,-1,0)
    let pose = EntityPose::IDENTITY
        .translate([0.5, 0.5, 0.5])
        .scale([0.9995, 0.9995, 0.9995])
        .scale([1.0, -1.0, -1.0])
        .translate([0.0, -1.0, 0.0]);
    let lid_pose = part_pose(pose, [0.0, 24.0, 0.0], [0.0; 3], [1.0; 3]);
    push_cube_quads(
        &mut out,
        lid_pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 0.0, [-8.0, -16.0, -8.0], [16.0, 12.0, 16.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        lid_pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 28.0, [-8.0, -8.0, -8.0], [16.0, 8.0, 16.0], &EntityFace::ALL),
    );
    let head_pose = part_pose(pose, [0.0, 12.0, 0.0], [0.0; 3], [1.0; 3]);
    push_cube_quads(
        &mut out,
        head_pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 52.0, [-3.0, 0.0, -3.0], [6.0, 6.0, 6.0], &EntityFace::ALL),
    );
    out
}

/// `BedRenderer` head or foot layer for the item path: `renderByItem` has no
/// level, so both pieces render facing `SOUTH` and the foot piece is offset
/// `z = -1`. `color` is the `DyeColor` name used in `entity/bed/<color>`.
pub fn bed_entity_mesh(color: &str) -> Vec<EntityQuad<'static>> {
    let texture: Cow<'static, str> = Cow::Owned(format!("entity/bed/{color}"));
    let mut out = Vec::new();
    // renderPiece: translate(0, 0.5625, foot ? -1 : 0); XP 90°;
    // translate(.5,.5,.5); ZP (180 + SOUTH.toYRot = 180); translate(-.5,-.5,-.5)
    let base = |foot: bool| {
        EntityPose::IDENTITY
            .translate([0.0, 0.5625, if foot { -1.0 } else { 0.0 }])
            .rotate_axis(0, std::f32::consts::FRAC_PI_2)
            .translate([0.5, 0.5, 0.5])
            .rotate_axis(2, std::f32::consts::PI)
            .translate([-0.5, -0.5, -0.5])
    };
    // Head layer: main(0,0), left_leg(50,6) rot(π/2,0,π/2),
    // right_leg(50,18) rot(π/2,0,π). Foot layer: main(0,22),
    // left_leg(50,0) box z-16 rot(π/2,0,0), right_leg(50,12) rot(π/2,0,3π/2).
    let head = base(false);
    push_cube_quads(
        &mut out,
        head,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 0.0, [0.0, 0.0, 0.0], [16.0, 16.0, 6.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        part_pose(head, [0.0, 0.0, 0.0], [std::f32::consts::FRAC_PI_2, 0.0, std::f32::consts::FRAC_PI_2], [1.0; 3]),
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(50.0, 6.0, [0.0, 6.0, 0.0], [3.0, 3.0, 3.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        part_pose(head, [0.0, 0.0, 0.0], [std::f32::consts::FRAC_PI_2, 0.0, std::f32::consts::PI], [1.0; 3]),
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(50.0, 18.0, [-16.0, 6.0, 0.0], [3.0, 3.0, 3.0], &EntityFace::ALL),
    );
    let foot = base(true);
    push_cube_quads(
        &mut out,
        foot,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 22.0, [0.0, 0.0, 0.0], [16.0, 16.0, 6.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        part_pose(foot, [0.0, 0.0, 0.0], [std::f32::consts::FRAC_PI_2, 0.0, 0.0], [1.0; 3]),
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(50.0, 0.0, [0.0, 6.0, -16.0], [3.0, 3.0, 3.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        part_pose(foot, [0.0, 0.0, 0.0], [std::f32::consts::FRAC_PI_2, 0.0, 3.0 * std::f32::consts::FRAC_PI_2], [1.0; 3]),
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(50.0, 12.0, [-16.0, 6.0, -16.0], [3.0, 3.0, 3.0], &EntityFace::ALL),
    );
    out
}

/// `BannerRenderer` + `BannerRenderer.createBodyLayer` for the item path:
/// no level means `translate(0.5, 0.5, 0.5)` then
/// `scale(0.6666667, -0.6666667, -0.6666667)`, `pole`/`bar` visible, and the
/// `flag` part at `y = -32` px with `xRot = -0.0025π` (the `$$15 = 0` pose at
/// `BlockPos.ZERO`, partial tick `0`). `color` tints the base layer via
/// `getTextureDiffuseColor`; pattern layers are additional passes over the
/// same flag geometry and are not part of this mesh.
pub fn banner_entity_mesh() -> Vec<EntityQuad<'static>> {
    let mut out = Vec::new();
    let pose = EntityPose::IDENTITY
        .translate([0.5, 0.5, 0.5])
        .scale([0.666_666_7, -0.666_666_7, -0.666_666_7]);
    let texture = Cow::Borrowed("entity/banner/base");
    push_cube_quads(
        &mut out,
        pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(44.0, 0.0, [-1.0, -30.0, -1.0], [2.0, 42.0, 2.0], &EntityFace::ALL),
    );
    push_cube_quads(
        &mut out,
        pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 42.0, [-10.0, -32.0, -1.0], [20.0, 2.0, 2.0], &EntityFace::ALL),
    );
    // flag.xRot = (-0.0125 + 0.01 * cos(0)) * π = -0.0025π; flag.y = -32 px.
    let flag_pose = part_pose(
        pose,
        [0.0, -32.0, 0.0],
        [-0.0025 * std::f32::consts::PI, 0.0, 0.0],
        [1.0; 3],
    );
    push_cube_quads(
        &mut out,
        flag_pose,
        texture.clone(),
        64.0,
        64.0,
        &EntityCubeSpec::new(0.0, 0.0, [-10.0, 0.0, -2.0], [20.0, 40.0, 1.0], &EntityFace::ALL),
    );
    out
}

/// `ConduitRenderer` for the item path: a fresh `ConduitBlockEntity` is not
/// active, so only the `shell` renders — `translate(0.5,0.5,0.5)` plus
/// `getActiveRotation(0) = 0` — the 6³ cube of `createShellLayer` on
/// `entity/conduit/base`.
pub fn conduit_entity_mesh() -> Vec<EntityQuad<'static>> {
    let mut out = Vec::new();
    let pose = EntityPose::IDENTITY.translate([0.5, 0.5, 0.5]);
    push_cube_quads(
        &mut out,
        pose,
        Cow::Borrowed("entity/conduit/base"),
        32.0,
        16.0,
        &EntityCubeSpec::new(0.0, 0.0, [-3.0, -3.0, -3.0], [6.0, 6.0, 6.0], &EntityFace::ALL),
    );
    out
}

/// `DecoratedPotRenderer` for the item path: no level and no wobble, facing
/// `SOUTH` (`getDirection` reads `HORIZONTAL_FACING`, default `SOUTH`,
/// `toYRot = 0`), so `translate(0.5,0,0.5); YP 180°; translate(-0.5,0,-0.5)`.
/// `base_texture` is `Sheets.DECORATED_POT_BASE`; `side_textures` are the four
/// side materials in `renderSide` order (front, back, left, right) — vanilla
/// uses `DECORATED_POT_SIDE` or a sherd pattern material per side.
pub fn decorated_pot_entity_mesh<'a>(
    base_texture: &'a str,
    side_textures: [&'a str; 4],
) -> Vec<EntityQuad<'a>> {
    let mut out = Vec::new();
    let pose = EntityPose::IDENTITY
        .translate([0.5, 0.0, 0.5])
        .rotate_axis(1, std::f32::consts::PI)
        .translate([-0.5, 0.0, -0.5]);
    // neck: two cubes under offsetAndRotation(0,37,16, xRot=π); the 0.2/−0.1
    // CubeDeformations are the grow args.
    let neck_pose = part_pose(pose, [0.0, 37.0, 16.0], [std::f32::consts::PI, 0.0, 0.0], [1.0; 3]);
    push_cube_quads(
        &mut out,
        neck_pose,
        Cow::Borrowed(base_texture),
        32.0,
        32.0,
        &EntityCubeSpec::new(0.0, 0.0, [4.0, 17.0, 4.0], [8.0, 3.0, 8.0], &EntityFace::ALL).grown(-0.1),
    );
    push_cube_quads(
        &mut out,
        neck_pose,
        Cow::Borrowed(base_texture),
        32.0,
        32.0,
        &EntityCubeSpec::new(0.0, 5.0, [5.0, 20.0, 5.0], [6.0, 1.0, 6.0], &EntityFace::ALL).grown(0.2),
    );
    // top/bottom: zero-height quads (14×0×14) at their part poses.
    for (offset, tex_off) in [([1.0, 16.0, 1.0], (-14.0, 13.0)), ([1.0, 0.0, 1.0], (-14.0, 13.0))] {
        let part = part_pose(pose, offset, [0.0; 3], [1.0; 3]);
        push_cube_quads(
            &mut out,
            part,
            Cow::Borrowed(base_texture),
            32.0,
            32.0,
            &EntityCubeSpec::new(tex_off.0, tex_off.1, [0.0, 0.0, 0.0], [14.0, 0.0, 14.0], &EntityFace::ALL),
        );
    }
    // Sides: one NORTH-visible 14×16×0 sheet per part pose, in render order
    // front, back, left, right (BACK pose has z-rot π, LEFT y-rot −π/2,
    // RIGHT y-rot +π/2 — `rotationZYX(π, 0, 0)` etc. via rot args
    // (xRot, yRot, zRot) as `PartPose.offsetAndRotation` stores them).
    let side = EntityCubeSpec::new(1.0, 0.0, [0.0, 0.0, 0.0], [14.0, 16.0, 0.0], &[EntityFace::North]);
    let sides = [
        ([1.0, 16.0, 15.0], [std::f32::consts::PI, 0.0, 0.0], side_textures[0]),
        ([15.0, 16.0, 1.0], [0.0, 0.0, std::f32::consts::PI], side_textures[1]),
        ([1.0, 16.0, 1.0], [0.0, -std::f32::consts::FRAC_PI_2, std::f32::consts::PI], side_textures[2]),
        ([15.0, 16.0, 15.0], [0.0, std::f32::consts::FRAC_PI_2, std::f32::consts::PI], side_textures[3]),
    ];
    for (offset, rot, texture) in sides {
        let part = part_pose(pose, offset, rot, [1.0; 3]);
        push_cube_quads(&mut out, part, Cow::Borrowed(texture), 16.0, 16.0, &side);
    }
    out
}

/// Skull layer family: which `SkullModel`/`DragonHeadModel`/`PiglinHeadModel`
/// layer definition the skull type bakes (`LayerDefinitions` registration).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkullLayer {
    /// `createMobHeadLayer`: head only, 64×32 — skeleton, wither skeleton,
    /// creeper.
    Mob,
    /// `createHumanoidHeadLayer`: head plus `hat` grow-0.25 layer, 64×64 —
    /// player, zombie.
    Humanoid,
    /// `DragonHeadModel.createHeadLayer`: 256×256 head + jaw child.
    Dragon,
    /// `PiglinHeadModel.createHeadModel`: `PiglinModel.addHead`, 64×64.
    Piglin,
}

/// `SkullBlockRenderer.renderSkull(null, 180, 0, …)`: `translate(0.5,0,0.5)`,
/// `scale(-1,-1,1)`, then `setupAnim` gives the head part `yRot = π`,
/// `xRot = 0`. `texture` is the `SKIN_BY_TYPE` sprite (e.g.
/// `entity/skeleton/skeleton`); the caller resolves player skins.
fn skull_head_pose() -> EntityPose {
    EntityPose::IDENTITY
        .translate([0.5, 0.0, 0.5])
        .scale([-1.0, -1.0, 1.0])
}

fn skull_entity_mesh_inner<'a>(layer: SkullLayer, texture: &'a str) -> Vec<EntityQuad<'a>> {
    let mut out = Vec::new();
    let pose = skull_head_pose();
    let head_pose = part_pose(pose, [0.0; 3], [0.0, std::f32::consts::PI, 0.0], [1.0; 3]);
    match layer {
        SkullLayer::Mob | SkullLayer::Humanoid => {
            let (tex_w, tex_h) = if layer == SkullLayer::Humanoid { (64.0, 64.0) } else { (64.0, 32.0) };
            push_cube_quads(
                &mut out,
                head_pose,
                Cow::Borrowed(texture),
                tex_w,
                tex_h,
                &EntityCubeSpec::new(0.0, 0.0, [-4.0, -8.0, -4.0], [8.0, 8.0, 8.0], &EntityFace::ALL),
            );
            if layer == SkullLayer::Humanoid {
                push_cube_quads(
                    &mut out,
                    head_pose,
                    Cow::Borrowed(texture),
                    tex_w,
                    tex_h,
                    &EntityCubeSpec::new(32.0, 0.0, [-4.0, -8.0, -4.0], [8.0, 8.0, 8.0], &EntityFace::ALL).grown(0.25),
                );
            }
        }
        SkullLayer::Dragon => {
            // `upper_lip`, `upper_head` (mirrored), two `scale`, two `nostril`
            // boxes under `head`; `jaw` is a child at offset (0,4,-8).
            for spec in [
                EntityCubeSpec::new(176.0, 44.0, [-6.0, -1.0, -24.0], [12.0, 5.0, 16.0], &EntityFace::ALL),
                EntityCubeSpec::new(112.0, 30.0, [-8.0, -8.0, -10.0], [16.0, 16.0, 16.0], &EntityFace::ALL).mirrored(),
                EntityCubeSpec::new(0.0, 0.0, [-5.0, -12.0, -4.0], [2.0, 4.0, 6.0], &EntityFace::ALL),
                EntityCubeSpec::new(112.0, 0.0, [-5.0, -3.0, -22.0], [2.0, 2.0, 4.0], &EntityFace::ALL),
                EntityCubeSpec::new(0.0, 0.0, [3.0, -12.0, -4.0], [2.0, 4.0, 6.0], &EntityFace::ALL),
                EntityCubeSpec::new(112.0, 0.0, [3.0, -3.0, -22.0], [2.0, 2.0, 4.0], &EntityFace::ALL),
            ] {
                push_cube_quads(&mut out, head_pose, Cow::Borrowed(texture), 256.0, 256.0, &spec);
            }
            let jaw_pose = part_pose(head_pose, [0.0, 4.0, -8.0], [0.0; 3], [1.0; 3]);
            push_cube_quads(
                &mut out,
                jaw_pose,
                Cow::Borrowed(texture),
                256.0,
                256.0,
                &EntityCubeSpec::new(176.0, 65.0, [-6.0, 0.0, -16.0], [12.0, 4.0, 16.0], &EntityFace::ALL),
            );
        }
        SkullLayer::Piglin => {
            for spec in [
                EntityCubeSpec::new(0.0, 0.0, [-5.0, -8.0, -4.0], [10.0, 8.0, 8.0], &EntityFace::ALL),
                EntityCubeSpec::new(31.0, 1.0, [-2.0, -4.0, -5.0], [4.0, 4.0, 1.0], &EntityFace::ALL),
                EntityCubeSpec::new(2.0, 4.0, [2.0, -2.0, -5.0], [1.0, 2.0, 1.0], &EntityFace::ALL),
                EntityCubeSpec::new(2.0, 0.0, [-3.0, -2.0, -5.0], [1.0, 2.0, 1.0], &EntityFace::ALL),
            ] {
                push_cube_quads(&mut out, head_pose, Cow::Borrowed(texture), 64.0, 64.0, &spec);
            }
            // left_ear/right_ear children of `head`, z-rot ∓π/6.
            for (offset, zrot, spec) in [
                ([4.5, -6.0, 0.0], -std::f32::consts::FRAC_PI_6, EntityCubeSpec::new(51.0, 6.0, [0.0, 0.0, -2.0], [1.0, 5.0, 4.0], &EntityFace::ALL)),
                ([-4.5, -6.0, 0.0], std::f32::consts::FRAC_PI_6, EntityCubeSpec::new(39.0, 6.0, [-1.0, 0.0, -2.0], [1.0, 5.0, 4.0], &EntityFace::ALL)),
            ] {
                let ear_pose = part_pose(head_pose, offset, [0.0, 0.0, zrot], [1.0; 3]);
                push_cube_quads(&mut out, ear_pose, Cow::Borrowed(texture), 64.0, 64.0, &spec);
            }
        }
    }
    out
}

/// `SkullBlockRenderer` + `LayerDefinitions` for the skull item types:
/// skeleton, wither skeleton and creeper bake the mob head layer (64×32, no
/// hat), player and zombie the humanoid layer (64×64, head + hat), dragon the
/// 256×256 head model, piglin the 64×64 `PiglinModel.addHead`. `texture` is
/// the `SKIN_BY_TYPE` sprite id.
pub fn skull_entity_mesh<'a>(layer: SkullLayer, texture: &'a str) -> Vec<EntityQuad<'a>> {
    skull_entity_mesh_inner(layer, texture)
}

/// The `builtin/entity` item family a model's parent chain selects, keyed by
/// vanilla item id — the same dispatch `BlockEntityWithoutLevelRenderer.renderByItem`
/// performs (`instanceof` checks on the item/block, not a texture lookup).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinEntityKind {
    /// `Items.SHIELD` → `ShieldModel`.
    Shield,
    /// `Items.TRIDENT` → `TridentModel` (BER even though the item model is
    /// `item/generated` + overrides, per `ItemRenderer.render`).
    Trident,
    /// `chest` / `trapped_chest` / `ender_chest`.
    Chest(ChestKind),
    /// `<color>_bed` — `BedBlock` via `BedBlockEntity`.
    Bed,
    /// `<color>_banner` — `AbstractBannerBlock` via `BannerBlockEntity`.
    Banner,
    /// `conduit`.
    Conduit,
    /// `decorated_pot`.
    DecoratedPot,
    /// `<color>_shulker_box` / `shulker_box` — `ShulkerBoxBlock`.
    ShulkerBox,
    /// Skull blocks: `skeleton_skull`, `wither_skeleton_skull`,
    /// `player_head`, `zombie_head`, `creeper_head`, `dragon_head`,
    /// `piglin_head`.
    Skull(SkullLayer),
}

/// Map a vanilla item id to its `builtin/entity` family, mirroring
/// `renderByItem`'s `instanceof` dispatch. Returns `None` for items vanilla
/// does not route to the BER.
pub fn builtin_entity_kind(item_id: &str) -> Option<BuiltinEntityKind> {
    let name = item_id.strip_prefix("minecraft:").unwrap_or(item_id);
    Some(match name {
        "shield" => BuiltinEntityKind::Shield,
        "trident" => BuiltinEntityKind::Trident,
        "chest" => BuiltinEntityKind::Chest(ChestKind::Normal),
        "trapped_chest" => BuiltinEntityKind::Chest(ChestKind::Trapped),
        "ender_chest" => BuiltinEntityKind::Chest(ChestKind::Ender),
        "conduit" => BuiltinEntityKind::Conduit,
        "decorated_pot" => BuiltinEntityKind::DecoratedPot,
        "shulker_box" => BuiltinEntityKind::ShulkerBox,
        "skeleton_skull" => BuiltinEntityKind::Skull(SkullLayer::Mob),
        "wither_skeleton_skull" => BuiltinEntityKind::Skull(SkullLayer::Mob),
        "creeper_head" => BuiltinEntityKind::Skull(SkullLayer::Mob),
        "player_head" => BuiltinEntityKind::Skull(SkullLayer::Humanoid),
        "zombie_head" => BuiltinEntityKind::Skull(SkullLayer::Humanoid),
        "dragon_head" => BuiltinEntityKind::Skull(SkullLayer::Dragon),
        "piglin_head" => BuiltinEntityKind::Skull(SkullLayer::Piglin),
        _ => {
            if name.strip_suffix("_bed").is_some() {
                return Some(BuiltinEntityKind::Bed);
            }
            if name.strip_suffix("_banner").is_some() {
                return Some(BuiltinEntityKind::Banner);
            }
            if name.strip_suffix("_shulker_box").is_some() {
                return Some(BuiltinEntityKind::ShulkerBox);
            }
            return None;
        }
    })
}

/// `SKIN_BY_TYPE` sprite ids (`SkullBlockRenderer`), minus the `textures/`
/// prefix and `.png` suffix the `Material`/`RenderType` layer expects.
fn skull_texture(layer: SkullLayer) -> &'static str {
    match layer {
        SkullLayer::Mob => "entity/skeleton/skeleton",
        SkullLayer::Humanoid => "entity/player/wide/steve",
        SkullLayer::Dragon => "entity/enderdragon/dragon",
        SkullLayer::Piglin => "entity/piglin/piglin",
    }
}

/// Build the `builtin/entity` mesh for a vanilla item id: the geometry and
/// per-part UVs `BlockEntityWithoutLevelRenderer.renderByItem` would emit,
/// in the model space described above. Banner/shulker pattern layers, skull
/// player skins, decorated-pot sherds, and trident throw poses are
/// component data the id alone cannot carry; the base meshes are emitted and
/// the texture id is the documented vanilla default for each.
pub fn builtin_entity_mesh(item_id: &str) -> Option<Vec<EntityQuad<'static>>> {
    resolve_builtin_entity_item_mesh(item_id, None)
}

/// One-call live dispatch for the `builtin/entity` families: the geometry
/// [`builtin_entity_mesh`] emits, plus the out-of-band colour a stack can
/// carry.
///
/// `color_hint` is the `DyeColor` name the stack's components resolved — the
/// `minecraft:dyed_color` a `shulker_box` stack keeps, or the dye a bed item
/// was crafted with — and it wins over the colour the item id spells, so
/// `minecraft:shulker_box` with a `light_blue` hint draws
/// `entity/shulker/shulker_light_blue` instead of the undyed sheet. Families
/// whose colour is not part of a texture name ignore it: banner, shield and
/// decorated-pot geometry is one base layer, and their dye tint, pattern layers
/// and sherd faces are component data this mesh does not carry.
pub fn resolve_builtin_entity_item_mesh(
    item_name: &str,
    color_hint: Option<&str>,
) -> Option<Vec<EntityQuad<'static>>> {
    let kind = builtin_entity_kind(item_name)?;
    let name = item_name.strip_prefix("minecraft:").unwrap_or(item_name);
    let hint = color_hint
        .map(|hint| {
            hint.trim()
                .trim_start_matches("minecraft:")
                .to_ascii_lowercase()
        })
        .filter(|hint| !hint.is_empty());
    let hint = hint.as_deref();
    Some(match kind {
        BuiltinEntityKind::Shield => shield_entity_mesh(false),
        BuiltinEntityKind::Trident => trident_entity_mesh(),
        BuiltinEntityKind::Chest(kind) => chest_entity_mesh(kind),
        BuiltinEntityKind::Bed => {
            // `Bed` is only selected by the `_bed` suffix, so the strip always
            // yields this item's own `DyeColor` name.
            let name_color = name.strip_suffix("_bed").unwrap_or("white");
            bed_entity_mesh(hint.unwrap_or(name_color))
        }
        BuiltinEntityKind::Banner => banner_entity_mesh(),
        BuiltinEntityKind::Conduit => conduit_entity_mesh(),
        BuiltinEntityKind::DecoratedPot => decorated_pot_entity_mesh(
            "decorated_pot_base",
            [
                "decorated_pot_side",
                "decorated_pot_side",
                "decorated_pot_side",
                "decorated_pot_side",
            ],
        ),
        BuiltinEntityKind::ShulkerBox => {
            // `shulker_box` carries no colour: `strip_suffix` misses and the
            // undyed sheet is the correct vanilla answer, not a fallback.
            let name_color = name
                .strip_suffix("_shulker_box")
                .filter(|color| !color.is_empty());
            shulker_box_entity_mesh(hint.or(name_color))
        }
        BuiltinEntityKind::Skull(layer) => {
            skull_entity_mesh(layer, skull_texture_for_item(name, layer))
        }
    })
}

/// `SKIN_BY_TYPE` for the head item a skull block entity holds: the per-type
/// `TextureMapping` overrides in `SkullBlockRenderer.render`, then the layer's
/// default skin from [`skull_texture`].
fn skull_texture_for_item(name: &str, layer: SkullLayer) -> &'static str {
    match (layer, name) {
        (SkullLayer::Mob, "creeper_head") => "entity/creeper/creeper",
        (SkullLayer::Mob, "wither_skeleton_skull") => "entity/skeleton/wither_skeleton",
        (SkullLayer::Humanoid, "zombie_head") => "entity/zombie/zombie",
        _ => skull_texture(layer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f32, expected: f32) -> bool {
        (actual - expected).abs() < 1.0e-4
    }

    /// Forward projection of a block-local point (`0..=1` per axis) into the
    /// normalised icon cell — the inverse of [`iso_face_uv`]. Test-only: it
    /// exists so the round-trip tests pin both halves of the mapping.
    fn iso_project(x: f32, y: f32, z: f32) -> (f32, f32) {
        let (a, b, c) = (x - 0.5, y - 0.5, z - 0.5);
        (
            0.5 - ISO_HALF_DIAGONAL * (a + c),
            0.5 - ISO_VERTICAL_EDGE * b + ISO_HALF_DIAMOND_HEIGHT * (a - c),
        )
    }

    /// GUI-ICON-2: the icon projection is vanilla's `display.gui` transform
    /// (`rotation [30, 225, 0]`, `scale 0.625`, inside
    /// `GuiGraphics.renderItem`'s `scale(16, -16, 16)`), so the top diamond is
    /// 2:1, the silhouette is taller than wide (`1.41421 : 1.57313`) and a
    /// vertical cube edge is `0.6124` diamond widths — not the `0.5` a square
    /// 2:1 diamond with a half-height side produces.
    #[test]
    fn iso_projection_matches_vanillas_gui_display_transform() {
        let corners = [
            iso_project(0.0, 1.0, 0.0),
            iso_project(1.0, 1.0, 1.0),
            iso_project(1.0, 1.0, 0.0),
            iso_project(0.0, 1.0, 1.0),
        ];
        let expected = [
            (0.949_49, 0.224_75),
            (0.050_51, 0.224_75),
            (0.5, 0.449_49),
            (0.5, 0.000_01),
        ];
        for (corner, want) in corners.iter().zip(expected) {
            assert!(
                close(corner.0, want.0) && close(corner.1, want.1),
                "top corner {corner:?} != {want:?}"
            );
        }

        let diamond_width = corners[0].0 - corners[1].0;
        assert!(
            close(ISO_VERTICAL_EDGE / diamond_width, 0.612_37),
            "vertical edge is {} diamond widths",
            ISO_VERTICAL_EDGE / diamond_width
        );
        assert!(close(diamond_width, std::f32::consts::SQRT_2 / 1.573_13));
        assert!(close(1.0 / diamond_width, 1.573_13 / std::f32::consts::SQRT_2));
        assert!(
            close(diamond_width * 0.5, 0.449_49),
            "top diamond must stay 2:1 ({diamond_width})"
        );
        assert_eq!(ISO_DIAMOND_WIDTH, std::f32::consts::SQRT_2);
    }

    /// The classifier inverts [`iso_project`]: every face's interior round trips
    /// to its own `(u, v)` instead of the rotated-square mapping the
    /// 2:1-diamond shortcut produced.
    #[test]
    fn iso_face_uv_inverts_the_projection_on_every_face() {
        // Interior samples: the shared face edges are legitimately ambiguous
        // and resolve to the top face first (see the test below).
        for x in [0.25, 0.5, 0.75] {
            for z in [0.25, 0.5, 0.75] {
                let (px, py) = iso_project(x, 1.0, z);
                let (face, u, v) = iso_face_uv(px, py).expect("top face on the projection");
                assert_eq!(face, IsoFace::Top);
                assert!(close(u, x) && close(v, z), "top ({u},{v}) != ({x},{z})");
            }
        }
        // EAST (`+x`) is sampled as `u = 1 - z`, `v = 1 - y`.
        for y in [0.25, 0.5, 0.75] {
            for z in [0.25, 0.5, 0.75] {
                let (px, py) = iso_project(1.0, y, z);
                let (face, u, v) = iso_face_uv(px, py).expect("east face on the projection");
                assert_eq!(face, IsoFace::Left);
                assert!(
                    close(u, 1.0 - z) && close(v, 1.0 - y),
                    "east ({u},{v}) != ({},{})",
                    1.0 - z,
                    1.0 - y
                );
            }
        }
        // NORTH (`-z`) is sampled as `u = 1 - x`, `v = 1 - y`.
        for x in [0.25, 0.5, 0.75] {
            for y in [0.25, 0.5, 0.75] {
                let (px, py) = iso_project(x, y, 0.0);
                let (face, u, v) = iso_face_uv(px, py).expect("north face on the projection");
                assert_eq!(face, IsoFace::Right);
                assert!(
                    close(u, 1.0 - x) && close(v, 1.0 - y),
                    "north ({u},{v}) != ({},{})",
                    1.0 - x,
                    1.0 - y
                );
            }
        }
        // The top diamond's shared edges keep the documented top-first
        // priority, so the silhouette never shows a seam.
        let (px, py) = iso_project(0.5, 1.0, 0.0);
        assert_eq!(
            iso_face_uv(px, py).map(|(face, ..)| face),
            Some(IsoFace::Top)
        );
    }

    /// The raster covers a tall hexagonal silhouette: square-cell corners stay
    /// transparent while the cube spans the full cell height.
    #[test]
    fn iso_raster_covers_a_tall_hexagon() {
        let white = [255u8; 16 * 16 * 4];
        let sprite = SpriteRgba::new(16, 16, &white);
        let out = render_isometric_block_icon_rgba(&sprite, &sprite, &sprite, 32, None);
        let opaque = |x: usize, y: usize| out[(y * 32 + x) * 4 + 3] > 0;
        for (x, y) in [(0usize, 0usize), (31, 0), (0, 31), (31, 31)] {
            assert!(!opaque(x, y), "corner ({x},{y}) must stay transparent");
        }
        assert!(opaque(16, 0) && opaque(16, 31), "cube must fill the height");
        assert!(opaque(16, 7), "top diamond centre");
        assert!(!opaque(0, 7), "left of the diamond stays transparent");
    }

    /// IR-1: `block/block.json`'s `display.gui` and the `minecraft_mix_light`
    /// values that pose produces for the GUI isometric icon path.
    ///
    /// The three numbers come from `light.glsl` (`min(1, (max(0, L0·n) +
    /// max(0, L1·n)) * 0.6 + 0.4)`), the `Lighting` static pair
    /// `normalize(±0.2, 1, ∓0.7)` and `GlStateManager.setupGui3DDiffuseLighting`
    /// (`S(1,-1,1) · Ry(62°)Rx(185.5°) · Ry(-22.5°)Rx(135°)`) against the quad
    /// normals rotated by `display.gui = [30, 225, 0]` under `scale(16,-16,16)`.
    #[test]
    fn gui_block_display_and_directional_lights_match_vanilla() {
        assert_eq!(GUI_BLOCK_DISPLAY.rotation_degrees, [30.0, 225.0, 0.0]);
        assert_eq!(GUI_BLOCK_DISPLAY.translation_blocks, [0.0; 3]);
        assert_eq!(GUI_BLOCK_DISPLAY.scale, [0.625; 3]);
        assert_eq!(IsoFace::Top.directional_light(), ISO_TOP_LIGHT);
        assert_eq!(IsoFace::Left.directional_light(), ISO_LEFT_LIGHT);
        assert_eq!(IsoFace::Right.directional_light(), ISO_RIGHT_LIGHT);
        assert_eq!(ISO_TOP_LIGHT, 1.0);
        assert!((ISO_LEFT_LIGHT - 0.651).abs() < 5.0e-4);
        assert!((ISO_RIGHT_LIGHT - 0.400).abs() < 5.0e-4);
        const {
            assert!(ISO_TOP_LIGHT > ISO_LEFT_LIGHT && ISO_LEFT_LIGHT > ISO_RIGHT_LIGHT);
        }
    }

    /// IR-4: `third_person_hand_pose` resolves `block/block`'s
    /// `display.thirdperson_righthand` and mirrors it for the left hand via
    /// `ItemTransforms`' lefthand fallback + `ItemTransform.apply`.
    #[test]
    fn third_person_hand_pose_matches_block_block_display() {
        let right =
            third_person_hand_pose(Some(BLOCK_THIRD_PERSON_RIGHT_HAND), None, false).unwrap();
        assert_eq!(right.translation_blocks, [0.0, 2.5 / MODEL_UNITS_PER_BLOCK, 0.0]);
        assert_eq!(right.scale, [0.375; 3]);
        assert!(close(right.rotation_radians[0], 75.0f32.to_radians()));
        assert!(close(right.rotation_radians[1], 45.0f32.to_radians()));
        assert!(close(right.rotation_radians[2], 0.0));
        // Missing lefthand entry falls back to righthand; `for_hand` negates
        // translation.x and rotation.y/z for the left hand.
        let left =
            third_person_hand_pose(Some(BLOCK_THIRD_PERSON_RIGHT_HAND), None, true).unwrap();
        assert_eq!(left.translation_blocks, right.translation_blocks);
        assert!(close(left.rotation_radians[0], right.rotation_radians[0]));
        assert!(close(left.rotation_radians[1], -right.rotation_radians[1]));
        // An explicit lefthand entry wins over the righthand fallback.
        let custom = ItemDisplayTransform {
            rotation_degrees: [0.0; 3],
            translation_blocks: [1.0, 0.0, 0.0],
            scale: [2.0; 3],
        };
        let left = third_person_hand_pose(Some(BLOCK_THIRD_PERSON_RIGHT_HAND), Some(custom), true)
            .unwrap();
        assert_eq!(left.translation_blocks[0], -1.0);
        assert_eq!(left.scale, [2.0; 3]);
        // No entries at all → `None`, i.e. vanilla's `NO_TRANSFORM`.
        assert!(third_person_hand_pose(None, None, false).is_none());
    }

    /// IR-2: each `builtin/entity` builder emits the vanilla part count —
    /// `ModelPart.Cube` polygons, six faces each — so the mesh is genuinely
    /// multi-part rather than a single box.
    #[test]
    fn builtin_entity_meshes_emit_vanilla_part_counts() {
        assert_eq!(shield_entity_mesh(false).len(), 2 * 6);
        assert_eq!(shield_entity_mesh(true).len(), 2 * 6);
        assert_eq!(trident_entity_mesh().len(), 5 * 6);
        assert_eq!(chest_entity_mesh(ChestKind::Normal).len(), 3 * 6);
        assert_eq!(chest_entity_mesh(ChestKind::Trapped).len(), 3 * 6);
        assert_eq!(chest_entity_mesh(ChestKind::Ender).len(), 3 * 6);
        assert_eq!(shulker_box_entity_mesh(None).len(), 3 * 6);
        assert_eq!(shulker_box_entity_mesh(Some("red")).len(), 3 * 6);
        assert_eq!(bed_entity_mesh("red").len(), 6 * 6);
        assert_eq!(banner_entity_mesh().len(), 3 * 6);
        assert_eq!(conduit_entity_mesh().len(), 6);
        // 4 base cubes (neck/top/bottom/collar = 24 faces) + 4 single-sided sherd walls = 28.
        assert_eq!(decorated_pot_entity_mesh("base", ["s0", "s1", "s2", "s3"]).len(), 28);
        assert_eq!(skull_entity_mesh(SkullLayer::Mob, "tex").len(), 6);
        assert_eq!(skull_entity_mesh(SkullLayer::Humanoid, "tex").len(), 2 * 6);
        assert_eq!(skull_entity_mesh(SkullLayer::Dragon, "tex").len(), 7 * 6);
        assert_eq!(skull_entity_mesh(SkullLayer::Piglin, "tex").len(), 6 * 6);
    }

    /// IR-2: distinct parts carry distinct UV windows — the shield's handle
    /// (`texOffs 26,0`) and plate (`texOffs 0,0`) must not sample the same
    /// texels, and every quad's UVs stay normalised.
    #[test]
    fn builtin_entity_parts_have_distinct_uv_windows() {
        let shield = shield_entity_mesh(false);
        assert_ne!(shield[0].uv, shield[6].uv, "handle vs plate UVs differ");
        let trident = trident_entity_mesh();
        // `left_spike` and `right_spike` share one `texOffs`/size spec; the
        // right one's `Polygon` mirror reverses the vertex array — corners and
        // their UVs together — so the UV window is the same, reversed.
        let left_spike_down = &trident[2 * 6];
        let right_spike_down = &trident[4 * 6];
        let mut reversed_uv = left_spike_down.uv;
        reversed_uv.reverse();
        assert_eq!(right_spike_down.uv, reversed_uv);
        assert_ne!(left_spike_down.corners, right_spike_down.corners);
        for quad in shield.iter().chain(trident.iter()) {
            for uv in &quad.uv {
                assert!(
                    uv.iter().all(|v| (0.0..=1.0).contains(v)),
                    "UV {:?} outside 0..=1",
                    uv
                );
            }
            for corner in &quad.corners {
                assert!(corner.iter().all(|v| v.is_finite()));
            }
        }
    }

    /// IR-2: `builtin_entity_kind` mirrors `renderByItem`'s dispatch — the
    /// `builtin/entity` family by item id, `None` for ordinary items.
    #[test]
    fn builtin_entity_kind_dispatches_vanilla_items() {
        assert_eq!(builtin_entity_kind("minecraft:shield"), Some(BuiltinEntityKind::Shield));
        assert_eq!(builtin_entity_kind("minecraft:trident"), Some(BuiltinEntityKind::Trident));
        assert_eq!(
            builtin_entity_kind("minecraft:ender_chest"),
            Some(BuiltinEntityKind::Chest(ChestKind::Ender))
        );
        assert_eq!(builtin_entity_kind("minecraft:white_bed"), Some(BuiltinEntityKind::Bed));
        assert_eq!(builtin_entity_kind("minecraft:blue_banner"), Some(BuiltinEntityKind::Banner));
        assert_eq!(
            builtin_entity_kind("minecraft:black_shulker_box"),
            Some(BuiltinEntityKind::ShulkerBox)
        );
        assert_eq!(
            builtin_entity_kind("minecraft:shulker_box"),
            Some(BuiltinEntityKind::ShulkerBox)
        );
        assert_eq!(
            builtin_entity_kind("minecraft:dragon_head"),
            Some(BuiltinEntityKind::Skull(SkullLayer::Dragon))
        );
        assert_eq!(builtin_entity_kind("minecraft:dirt"), None);
        // A banner *pattern* item is not the banner block's BER model.
        assert_eq!(builtin_entity_kind("minecraft:creeper_banner_pattern"), None);
        assert_eq!(builtin_entity_kind("minecraft:iron_ingot"), None);
    }

    /// IR-2: `builtin_entity_mesh` selects the documented vanilla texture per
    /// family — chest kind, bed colour, shulker colour, skull skin.
    #[test]
    fn builtin_entity_mesh_selects_vanilla_textures() {
        let chest = builtin_entity_mesh("minecraft:trapped_chest").unwrap();
        assert!(chest.iter().all(|q| q.texture == "entity/chest/trapped"));
        let bed = builtin_entity_mesh("minecraft:red_bed").unwrap();
        assert!(bed.iter().all(|q| q.texture == "entity/bed/red"));
        let shulker = builtin_entity_mesh("minecraft:white_shulker_box").unwrap();
        assert!(shulker
            .iter()
            .all(|q| q.texture == "entity/shulker/shulker_white"));
        let plain = builtin_entity_mesh("minecraft:shulker_box").unwrap();
        assert!(plain.iter().all(|q| q.texture == "entity/shulker/shulker"));
        let creeper = builtin_entity_mesh("minecraft:creeper_head").unwrap();
        assert!(creeper.iter().all(|q| q.texture == "entity/creeper/creeper"));
        let shield = builtin_entity_mesh("minecraft:shield").unwrap();
        assert!(shield
            .iter()
            .all(|q| q.texture == "entity/shield_base_nopattern"));
        assert!(builtin_entity_mesh("minecraft:dirt").is_none());
    }

    /// The live dispatch reaches every `builtin/entity` family
    /// `renderByItem` branches on, and each family keeps the vanilla part count
    /// and sheet the dedicated builder documents.
    #[test]
    fn resolve_builtin_entity_item_mesh_dispatches_every_ber_family() {
        let mesh = |name: &str| {
            resolve_builtin_entity_item_mesh(name, None)
                .unwrap_or_else(|| panic!("{name} must resolve a builtin/entity mesh"))
        };
        let textured = |name: &str| {
            let quads = mesh(name);
            let texture = quads[0].texture.clone();
            assert!(
                quads.iter().all(|quad| quad.texture == texture),
                "{name} must sample one sheet"
            );
            (quads.len(), texture)
        };

        assert_eq!(
            textured("minecraft:shield"),
            (2 * 6, "entity/shield_base_nopattern".into())
        );
        assert_eq!(textured("minecraft:trident"), (5 * 6, "entity/trident".into()));
        assert_eq!(
            textured("minecraft:chest"),
            (3 * 6, "entity/chest/normal".into())
        );
        assert_eq!(
            textured("minecraft:trapped_chest"),
            (3 * 6, "entity/chest/trapped".into())
        );
        assert_eq!(
            textured("minecraft:ender_chest"),
            (3 * 6, "entity/chest/ender".into())
        );
        assert_eq!(textured("minecraft:red_bed"), (6 * 6, "entity/bed/red".into()));
        assert_eq!(
            textured("minecraft:blue_banner"),
            (3 * 6, "entity/banner/base".into())
        );
        assert_eq!(textured("minecraft:conduit"), (6, "entity/conduit/base".into()));
        assert_eq!(
            textured("minecraft:white_shulker_box"),
            (3 * 6, "entity/shulker/shulker_white".into())
        );
        assert_eq!(
            textured("minecraft:shulker_box"),
            (3 * 6, "entity/shulker/shulker".into())
        );
        // Skull families differ by layer and by the per-type skin override.
        assert_eq!(
            textured("minecraft:skeleton_skull"),
            (6, "entity/skeleton/skeleton".into())
        );
        assert_eq!(
            textured("minecraft:wither_skeleton_skull"),
            (6, "entity/skeleton/wither_skeleton".into())
        );
        assert_eq!(
            textured("minecraft:creeper_head"),
            (6, "entity/creeper/creeper".into())
        );
        assert_eq!(
            textured("minecraft:player_head"),
            (2 * 6, "entity/player/wide/steve".into())
        );
        assert_eq!(
            textured("minecraft:dragon_head"),
            (7 * 6, "entity/enderdragon/dragon".into())
        );

        // The decorated pot is the one family with more than one sheet: the
        // base cubes plus the four single-sided sherd walls, which fall back to
        // the vanilla `DECORATED_POT_SIDE` pattern.
        let pot = mesh("minecraft:decorated_pot");
        assert_eq!(pot.len(), 28);
        assert_eq!(
            pot.iter()
                .filter(|quad| quad.texture == "decorated_pot_base")
                .count(),
            24
        );
        assert_eq!(
            pot.iter()
                .filter(|quad| quad.texture == "decorated_pot_side")
                .count(),
            4
        );

        // A namespace-less registry name resolves identically, which is what
        // the hotbar snapshot hands the live path.
        assert_eq!(
            resolve_builtin_entity_item_mesh("shield", None).unwrap().len(),
            2 * 6
        );
    }

    /// Ordinary items are not `builtin/entity` models: the caller must keep the
    /// sprite/block path for them instead of drawing a BER mesh.
    #[test]
    fn resolve_builtin_entity_item_mesh_returns_none_for_regular_items() {
        for name in [
            "minecraft:diamond",
            "minecraft:iron_ingot",
            "minecraft:dirt",
            "minecraft:white_wool",
            "minecraft:wooden_sword",
            // A banner *pattern* item is not the banner block's BER model.
            "minecraft:creeper_banner_pattern",
            "",
        ] {
            assert!(
                resolve_builtin_entity_item_mesh(name, None).is_none(),
                "{name} must not resolve a builtin/entity mesh"
            );
        }
    }

    /// The colour hint wins over the colour the item id spells, so a
    /// component-dyed `shulker_box` reaches its own sheet, and a family whose
    /// colour is not a texture name ignores the hint.
    #[test]
    fn resolve_builtin_entity_item_mesh_applies_the_color_hint() {
        let dyed = resolve_builtin_entity_item_mesh("minecraft:shulker_box", Some("light_blue"))
            .expect("dyed shulker box");
        assert!(dyed
            .iter()
            .all(|quad| quad.texture == "entity/shulker/shulker_light_blue"));

        // A bed's dye comes from the item id unless a hint overrides it.
        let hinted = resolve_builtin_entity_item_mesh(
            "minecraft:red_bed",
            Some("minecraft:lime"),
        )
        .expect("lime bed");
        assert!(hinted.iter().all(|quad| quad.texture == "entity/bed/lime"));
        assert_eq!(
            resolve_builtin_entity_item_mesh("minecraft:red_bed", None).unwrap()[0].texture,
            "entity/bed/red"
        );

        // Blank hints are "no hint", not a colour named "".
        assert_eq!(
            resolve_builtin_entity_item_mesh("minecraft:shulker_box", Some("  ")).unwrap()[0]
                .texture,
            "entity/shulker/shulker"
        );

        // A conduit has one sheet; the hint must not invent a suffix.
        let conduit = resolve_builtin_entity_item_mesh("minecraft:conduit", Some("red"))
            .expect("conduit");
        assert!(conduit
            .iter()
            .all(|quad| quad.texture == "entity/conduit/base"));
    }
}

#[cfg(test)]
mod item_color_tests {
    use super::*;

    fn rule(item: &str, kind: ItemColorKind, gate: ItemTintGate, argb: u32) -> ItemTintRule {
        ItemTintRule::new(item, kind, gate, argb)
    }

    /// `fhu.h` (leather armour) offsets 0-12: `tintIndex > 0 ? -1 :
    /// DyedItemColor.getOrDefault(stack, 0xFFA06540)`.
    #[test]
    fn leather_armour_tints_layer_0_with_the_leather_default() {
        let colors = ItemColors::with_rules([rule(
            "minecraft:leather_helmet",
            ItemColorKind::Dyed,
            ItemTintGate::Index(0),
            0xFFA0_6540,
        )]);
        let components = ItemColorComponents::default();
        assert_eq!(
            colors.tint_rgb("minecraft:leather_helmet", 0, &components),
            Some([0xA0, 0x65, 0x40])
        );
        // `tintIndex > 0` answers -1, i.e. no tint at all.
        assert_eq!(colors.tint_rgb("minecraft:leather_helmet", 1, &components), None);
        // A dyed stack wins over the default.
        let dyed = ItemColorComponents {
            dyed_argb: Some(0xFF12_3456),
            ..ItemColorComponents::default()
        };
        assert_eq!(
            colors.tint_rgb("minecraft:leather_helmet", 0, &dyed),
            Some([0x12, 0x34, 0x56])
        );
        // `fhu.g` (wolf armour) gates on `tintIndex == 1` and defaults to 0.
        let wolf = ItemColors::with_rules([rule(
            "minecraft:wolf_armor",
            ItemColorKind::WolfArmor,
            ItemTintGate::Index(1),
            0xFF00_0000,
        )]);
        assert_eq!(wolf.tint_rgb("minecraft:wolf_armor", 1, &components), Some([0, 0, 0]));
        assert_eq!(wolf.tint_rgb("minecraft:wolf_armor", 0, &components), None);
    }

    /// `fhu.d` (potions / tipped arrows): `tintIndex > 0 ? -1 :
    /// PotionContents.getColorOr(0xFF385DC6)`.
    #[test]
    fn potions_and_tipped_arrows_tint_layer_0_with_the_water_default() {
        let colors = ItemColors::with_rules([
            rule("minecraft:potion", ItemColorKind::Potion, ItemTintGate::Index(0), 0xFF38_5DC6),
            rule(
                "minecraft:tipped_arrow",
                ItemColorKind::Potion,
                ItemTintGate::Index(0),
                0xFF38_5DC6,
            ),
        ]);
        let water = ItemColorComponents::default();
        for item in ["minecraft:potion", "minecraft:tipped_arrow"] {
            assert_eq!(
                colors.tint_rgb(item, 0, &water),
                Some([0x38, 0x5D, 0xC6]),
                "{item} must take the water default"
            );
            assert_eq!(colors.tint_rgb(item, 1, &water), None);
        }
        // A resolved `potion_contents` colour is what a real bottle carries; the
        // caller owns that formula because it holds the component.
        let poison = ItemColorComponents {
            potion_argb: Some(0xFF4E_9331),
            ..ItemColorComponents::default()
        };
        assert_eq!(
            colors.tint_rgb("minecraft:potion", 0, &poison),
            Some([0x4E, 0x93, 0x31])
        );
    }

    /// `fhu.e` (firework stars): per-channel integer mean of
    /// `FireworkExplosion.getColors()`, `0xFF8A8A8A` when the list is empty.
    #[test]
    fn firework_stars_average_their_explosion_colours() {
        let colors = ItemColors::with_rules([rule(
            "minecraft:firework_star",
            ItemColorKind::Firework,
            ItemTintGate::Index(1),
            0xFF8A_8A8A,
        )]);
        let empty = ItemColorComponents::default();
        assert_eq!(
            colors.tint_rgb("minecraft:firework_star", 1, &empty),
            Some([0x8A, 0x8A, 0x8A])
        );
        assert_eq!(colors.tint_rgb("minecraft:firework_star", 0, &empty), None);
        let two = ItemColorComponents {
            firework_colors: vec![0xFF10_2030, 0xFF30_4050],
            ..ItemColorComponents::default()
        };
        // (0x10+0x30)/2 = 0x20, (0x20+0x40)/2 = 0x30, (0x30+0x50)/2 = 0x40.
        assert_eq!(
            colors.tint_rgb("minecraft:firework_star", 1, &two),
            Some([0x20, 0x30, 0x40])
        );
    }

    /// `SpawnEggItem.getColor(tintIndex)`: background then highlight, no third.
    #[test]
    fn spawn_eggs_expose_a_background_and_a_highlight() {
        let mut base = rule(
            "minecraft:zombie_spawn_egg",
            ItemColorKind::SpawnEgg,
            ItemTintGate::Any,
            0xFF7A_9A2E,
        );
        base.highlight_argb = Some(0xFF5E_7A26);
        let colors = ItemColors::with_rules([base]);
        let components = ItemColorComponents::default();
        assert_eq!(
            colors.tint_rgb("minecraft:zombie_spawn_egg", 0, &components),
            Some([0x7A, 0x9A, 0x2E])
        );
        assert_eq!(
            colors.tint_rgb("minecraft:zombie_spawn_egg", 1, &components),
            Some([0x5E, 0x7A, 0x26])
        );
        assert_eq!(
            colors.tint_rgb("minecraft:zombie_spawn_egg", 2, &components),
            None
        );
        // The entity's own colours replace both entries.
        let entity = ItemColorComponents {
            spawn_egg_colors: Some([0xFF00_0001, 0xFF00_0002]),
            ..ItemColorComponents::default()
        };
        assert_eq!(
            colors.tint_rgb("minecraft:zombie_spawn_egg", 0, &entity),
            Some([0, 0, 1])
        );
        assert_eq!(
            colors.tint_rgb("minecraft:zombie_spawn_egg", 1, &entity),
            Some([0, 0, 2])
        );
    }

    fn provider(
        item: &str,
        kind: ItemColorProviderKind,
        gate: Option<u32>,
        default_argb: u32,
        highlight_argb: Option<u32>,
    ) -> ItemColorProvider {
        ItemColorProvider {
            items: vec![item.to_owned()],
            kind,
            gate,
            default_argb,
            highlight_argb,
            source: format!("sentry: {item}"),
        }
    }

    /// The registry is built from the loader's rows, so every provider kind the
    /// extractor can emit has to reach an [`ItemColorKind`] here, and every tint
    /// answer is the row's. The ids are sentinels: no hand-written table in this
    /// crate can answer them.
    #[test]
    fn the_loader_rows_build_the_tint_registry() {
        let rows = [
            provider("minecraft:sentry_leather", ItemColorProviderKind::Dyed,
                     Some(0), 0xFFA0_6540, None),
            provider("minecraft:sentry_wolf", ItemColorProviderKind::WolfArmor,
                     Some(1), 0x0000_0000, None),
            provider("minecraft:sentry_potion", ItemColorProviderKind::Potion,
                     Some(0), 0xFF38_5DC6, None),
            provider("minecraft:sentry_egg", ItemColorProviderKind::SpawnEgg,
                     None, 0xFF7A_9A2E, Some(0xFF5E_7A26)),
            provider("minecraft:sentry_star", ItemColorProviderKind::Firework,
                     Some(1), 0xFF8A_8A8A, None),
            provider("minecraft:sentry_map", ItemColorProviderKind::Map,
                     Some(0), 0xFF46_402E, None),
            provider("minecraft:sentry_grass", ItemColorProviderKind::BlockTint,
                     None, 0xFF7C_BD6B, None),
            provider("minecraft:sentry_fern", ItemColorProviderKind::Grass,
                     None, 0xFF7C_BD6B, None),
            provider("minecraft:sentry_leaves", ItemColorProviderKind::Foliage,
                     None, 0xFF48_B518, None),
            provider("minecraft:sentry_pad", ItemColorProviderKind::Constant,
                     None, 0xFF71_C35C, None),
        ];
        let colors = ItemColors::from_providers(&rows);
        assert_eq!(colors.len(), rows.len());
        let components = ItemColorComponents::default();
        // Leather: `tintIndex == 0` and the `DyedItemColor` default.
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_leather", 0, &components),
            Some([0xA0, 0x65, 0x40])
        );
        assert_eq!(colors.tint_rgb("minecraft:sentry_leather", 1, &components), None);
        // Wolf armour: the second dyed layer, and a zero default is a colour.
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_wolf", 1, &components),
            Some([0x00, 0x00, 0x00])
        );
        assert_eq!(colors.tint_rgb("minecraft:sentry_wolf", 0, &components), None);
        // Potions: `0xFF385DC6` when the stack names no effect colour.
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_potion", 0, &components),
            Some([0x38, 0x5D, 0xC6])
        );
        // Spawn eggs answer both indices from the row's pair.
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_egg", 0, &components),
            Some([0x7A, 0x9A, 0x2E])
        );
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_egg", 1, &components),
            Some([0x5E, 0x7A, 0x26])
        );
        assert_eq!(colors.tint_rgb("minecraft:sentry_egg", 2, &components), None);
        // A firework star's empty explosion colour, on `tintIndex == 1` only.
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_star", 1, &components),
            Some([0x8A, 0x8A, 0x8A])
        );
        assert_eq!(colors.tint_rgb("minecraft:sentry_star", 0, &components), None);
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_map", 0, &components),
            Some([0x46, 0x40, 0x2E])
        );
        // A block item and a grass item answer every index: the block provider
        // owns the tint index, not the item.
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_grass", 7, &components),
            Some([0x7C, 0xBD, 0x6B])
        );
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_leaves", 0, &components),
            Some([0x48, 0xB5, 0x18])
        );
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_pad", 0, &components),
            Some([0x71, 0xC3, 0x5C])
        );
        // A dyed stack wins over the row's default.
        let dyed = ItemColorComponents {
            dyed_argb: Some(0xFF12_3456),
            ..ItemColorComponents::default()
        };
        assert_eq!(
            colors.tint_rgb("minecraft:sentry_leather", 0, &dyed),
            Some([0x12, 0x34, 0x56])
        );
    }

    /// No rows — an artifact that predates the section — leaves every item
    /// untinted: the documented no-fact path, which the icon report counts.
    #[test]
    fn no_registration_rows_leave_every_item_untinted() {
        let colors = ItemColors::from_providers(&[]);
        assert!(colors.is_empty());
        assert_eq!(colors.len(), 0);
        let components = ItemColorComponents::default();
        for item in [
            "minecraft:sentry_leather",
            "minecraft:sentry_grass",
            "minecraft:sentry_egg",
            "minecraft:sentry_potion",
        ] {
            assert_eq!(colors.tint_rgb(item, 0, &components), None, "{item}");
        }
    }

    /// The isometric icon's side overlay is tinted before it is composited, so a
    /// `grass_block` side band takes the biome colour instead of staying white.
    #[test]
    fn a_tinted_overlay_multiplies_before_it_composites() {
        let base = [100u8, 100, 100, 255, 100, 100, 100, 255];
        let overlay = [255u8, 255, 255, 128, 0, 0, 0, 0];
        let base = SpriteRgba::new(2, 1, &base);
        let overlay = SpriteRgba::new(2, 1, &overlay);
        let untinted = composite_tinted_overlay_rgba(&base, &overlay, None);
        let tinted = composite_tinted_overlay_rgba(&base, &overlay, Some([0x59, 0xAE, 0x30]));
        assert_eq!(&untinted[0..3], &[178, 178, 178]);
        assert!(tinted[0] < untinted[0] && tinted[2] < tinted[0]);
        // A transparent overlay texel leaves the base alone.
        assert_eq!(&tinted[4..7], &[100, 100, 100]);
    }
}

#[cfg(test)]
mod item_foil_2d_tests {
    use super::*;

    #[test]
    fn foil_lifts_opaque_pixels_by_vanilla_display_composite_and_masks_transparent() {
        let icon_rgba = [
            40u8, 60, 80, 255, // opaque pixel
            40, 60, 80, 0, // transparent silhouette exterior
        ];
        let icon = SpriteRgba::new(2, 1, &icon_rgba);
        let glint_rgba = [128u8, 64, 200, 255];
        let glint = SpriteRgba::new(1, 1, &glint_rgba);
        let params = ItemFoilParams::new(1_000);

        let out = apply_item_foil_rgba(&icon, &glint, params);
        let expected = glint_composite(
            [40.0 / 255.0, 60.0 / 255.0, 80.0 / 255.0],
            [128.0 / 255.0, 64.0 / 255.0, 200.0 / 255.0],
            DEFAULT_GLINT_STRENGTH,
        );
        for ch in 0..3 {
            let want = (expected[ch] * 255.0).round() as u8;
            assert_eq!(out[ch], want, "channel {ch} must match vanilla display lift");
        }
        assert_eq!(out[3], 255, "alpha channel must remain untouched");
        assert_eq!(
            &out[4..8],
            &[40, 60, 80, 0],
            "transparent icon texels must not receive foil"
        );
    }

    #[test]
    fn foil_zero_strength_and_low_alpha_glint_leave_icon_unchanged() {
        let icon_rgba = [90u8, 120, 150, 255];
        let icon = SpriteRgba::new(1, 1, &icon_rgba);
        let glint_rgba = [200u8, 100, 255, 255];
        let glint = SpriteRgba::new(1, 1, &glint_rgba);

        assert_eq!(
            apply_item_foil_rgba(&icon, &glint, ItemFoilParams::with_options(500, 0.5, 0.0)),
            icon_rgba
        );

        let low_alpha_glint = [200u8, 100, 255, 10]; // 10/255 < 0.1 discard threshold
        let discard_glint = SpriteRgba::new(1, 1, &low_alpha_glint);
        assert_eq!(
            apply_item_foil_rgba(&icon, &discard_glint, ItemFoilParams::new(500)),
            icon_rgba
        );
    }

    #[test]
    fn foil_scrolls_over_time_on_patterned_glint_sheet() {
        let icon_rgba = [32u8, 32, 32, 255].repeat(4);
        let icon = SpriteRgba::new(2, 2, &icon_rgba);
        let glint_rgba = [
            220u8, 80, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 220, 80, 255, 255,
        ];
        let glint = SpriteRgba::new(2, 2, &glint_rgba);

        let t0 = apply_item_foil_rgba(&icon, &glint, ItemFoilParams::new(0));
        let t1 = apply_item_foil_rgba(&icon, &glint, ItemFoilParams::new(3_500));
        assert_ne!(t0, t1, "scrolling glint texture must advance with elapsed_millis");
    }

    #[test]
    fn render_2d_item_icon_composites_tinted_layers_and_optional_foil() {
        let base_rgba = [200u8, 200, 200, 255];
        let overlay_rgba = [255u8, 255, 255, 128];
        let base = SpriteRgba::new(1, 1, &base_rgba);
        let overlay = SpriteRgba::new(1, 1, &overlay_rgba);
        let glint_rgba = [180u8, 90, 255, 255];
        let glint = SpriteRgba::new(1, 1, &glint_rgba);

        let plain = render_2d_item_icon_rgba(
            &[(&base, None), (&overlay, Some([100, 200, 50]))],
            2,
            None,
        );
        assert_eq!(plain.len(), 2 * 2 * 4);
        let foiled = render_2d_item_icon_rgba(
            &[(&base, None), (&overlay, Some([100, 200, 50]))],
            2,
            Some((&glint, ItemFoilParams::new(250))),
        );
        assert_eq!(foiled.len(), plain.len());
        assert!(foiled[2] > plain[2], "purple glint must lift blue channel");
        assert!(render_2d_item_icon_rgba(&[], 16, None).is_empty());
        assert!(render_2d_item_icon_rgba(&[(&base, None)], 0, None).is_empty());
    }
}
