// SPDX-License-Identifier: LGPL-3.0-or-later
//! Provenance-checked reader for the pinned 1.21.1 client graphics facts.
//!
//! `tools/vanilla_graphics_facts.py` derives
//! `assets/vanilla_graphics_facts_1211.json` from the player's own client jar
//! (archive members for the resource tier, `javap` over the pinned official
//! mappings for the bytecode tier). This module is the **only** production
//! reader of that artifact: no other file opens the JSON, so a stale table
//! cannot creep back in beside it.
//!
//! Sections read here, each of which must name its derivation in the artifact:
//!
//! - `dyes` — `DyeColor.<clinit>` declaration order, serialized names, sRGB
//! - `mob_effects` — `MobEffects.<clinit>` order, category, particle colour,
//!   icon sprite id
//! - `dyed_entity_textures` — the dye-parameterised `entity/bed/*`,
//!   `entity/shulker/shulker_*` and `entity/llama/decor/*` texture members
//! - `atlas_sources` — every atlas's `SpriteSourceList` and the sprite ids it
//!   resolves to (`paintings` 51, `particles` 228, `gui` 400, …), so a
//!   consumer keying a sprite by name reads the jar's own catalogue instead of
//!   listing the names itself
//! - `redstone_wire_tint` — the 16 power colours
//! - `block_tint_providers` — `BlockColors.createDefault()` registrations
//! - `item_use` — per-item `ItemStack.getUseDuration`/`Item.getUseAnimation`:
//!   the `minecraft:food` eat-seconds rule and its two defaults, each item
//!   class override, and the items whose duration is stack component data
//! - `crossbow_charge_enchantments` — the `minecraft:crossbow_charge_time`
//!   effects that define `CrossbowItem.getChargeDuration`'s Quick Charge curve
//! - `firework` — `FireworkExplosion$Shape` ids/names and the per-shape
//!   `createParticle*` arguments the starter dispatches, including the star and
//!   creeper outline tables
//! - `block_render_types` — `ItemBlockRenderTypes`: which chunk pass every block
//!   and fluid renders through, the `LeavesBlock` rule (`cutout_mipped` when
//!   fancy graphics is on, `solid` when it is off), and the LeavesBlock family,
//!   which is a class fact of the jar rather than a `*_leaves` name convention
//!
//! A consumer that cannot read a fact renders the documented no-fact path
//! (untinted, unnamed, no icon). There is no approximate stand-in: the whole
//! artifact is either parsed and validated, or [`active`] answers `None` and
//! [`unavailable_reason`] says why.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use megu_client_mesh::firework_particles::{FireworkFacts, FireworkShape, FireworkShapeSpawn};
use megu_core::json::{parse_json_with_limits, JsonLimits, JsonValue};

/// Artifact file name, inside the host's `assets/` directory.
pub const ARTIFACT: &str = "vanilla_graphics_facts_1211.json";
/// Artifact path relative to the repository (or game) root.
pub const ARTIFACT_RELATIVE: &str = "assets/vanilla_graphics_facts_1211.json";
/// Schema the reader understands; the extractor bumps it on a shape change.
pub const SUPPORTED_FORMAT: u64 = 1;
/// Version the artifact must have been generated for.
pub const MINECRAFT: &str = "1.21.1";
/// The generator named in the artifact header.
pub const GENERATOR: &str = "tools/vanilla_graphics_facts.py";
/// The pinned 1.21.1 client jar the artifact must have been derived from.
///
/// The bytecode tier's numbers (`item_use`, the tint lambdas, the dye order)
/// are that jar's classes, so a document from another jar is refused rather
/// than answering another jar's durations and colours.
pub const CLIENT_JAR_SHA1: &str = "30c73b1c5da787909b2f73340419fdf13b9def88";
/// Generator epoch this reader understands. The extractor bumps it when a
/// section's shape changes, so an artifact from another epoch fails closed
/// instead of being misread.
///
/// `block_render_types` stayed inside this epoch because it is additive: an
/// artifact without it still parses, and [`VisualFacts::block_render_types_present`]
/// reports the gap. Bumping would make every reader of the epoch — including
/// the installer's header gate — refuse a document that is otherwise complete.
pub const SUPPORTED_EXTRACTOR_VERSION: u64 = 4;
/// The enchantment effect component that rewrites the crossbow charge time.
const CROSSBOW_CHARGE_EFFECT: &str = "minecraft:crossbow_charge_time";

const MAX_ARTIFACT_BYTES: usize = 4 * 1024 * 1024;
const JSON_LIMITS: JsonLimits = JsonLimits {
    max_depth: 16,
    max_nodes: 400_000,
    max_bytes: MAX_ARTIFACT_BYTES,
};

/// `FoliageColor.getEvergreenColor()` — `dcq.a()` in the pinned jar.
pub const FOLIAGE_EVERGREEN: u32 = 0x619961;
/// `FoliageColor.getBirchColor()` — `dcq.b()` in the pinned jar.
pub const FOLIAGE_BIRCH: u32 = 0x80A755;

/// A refused artifact, input or self-check.
#[derive(Debug, PartialEq, Eq)]
pub struct FactsError(String);

impl FactsError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for FactsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where the live facts came from, so a diagnostic can name the input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactsSource {
    pub path: PathBuf,
    pub format: u64,
    pub minecraft: String,
    pub generated_by: String,
    pub extractor_version: u64,
    pub jar_sha1: String,
    pub mappings_sha256: Option<String>,
}

/// The three biome colormap lanes `BlockColors` registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiomeTint {
    Grass,
    Foliage,
    Water,
}

/// The stem lambda `BlockColors.createDefault()` registers for `melon_stem`
/// and `pumpkin_stem`, as `0xRRGGBB`.
///
/// The gradient is the vanilla formula (`red = age * 32`, `green = 255 - age *
/// 8`, `blue = age * 4`), not a table: `StemBlock.AGE` is an integer property
/// limited to `0..=7`, and its endpoint is the colour the jar hands
/// `attached_pumpkin_stem` as a constant (`0xE0C71C`), which a caller can use
/// to check the two agree. The clamp is the property's own range, so a state
/// outside it cannot exist in vanilla and the arithmetic never underflows.
pub fn stem_age_tint(age: u8) -> u32 {
    let age = u32::from(age.min(7));
    let red = age * 32;
    let green = 255 - age * 8;
    let blue = age * 4;
    (red << 16) | (green << 8) | blue
}

/// How one registered block tint resolves, derived from the provider's kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TintSource {
    /// Sample the biome colormap for this lane.
    Biome(BiomeTint),
    /// A constant `0xRRGGBB` the lambda returns in a loaded world.
    Constant(u32),
    /// `RedStoneWireBlock.getColorForPower(state.getValue(POWER))`; the caller
    /// reads the `power` property and [`VisualFacts::wire_color`].
    RedstonePower,
    /// `StemBlock.AGE` through [`stem_age_tint`]; the caller reads the `age`
    /// property.
    StemAge,
    /// A shape this slice cannot express (an unclassified lambda).
    Unsupported,
}

/// One field of `BlockColors`' lambda evidence, as the extractor names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TintKind {
    Constant,
    Grass,
    GrassConstant,
    Foliage,
    FoliageConstant,
    FoliageEvergreenConstant,
    FoliageBirchConstant,
    Water,
    StemAge,
    RedstonePower,
    /// `tintIndex == 0` answers `-1`, i.e. that index carries no tint.
    TintIndexNegative,
    Unclassified,
}

impl TintKind {
    fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "constant" => Self::Constant,
            "grass" => Self::Grass,
            "grass_constant" => Self::GrassConstant,
            "foliage" => Self::Foliage,
            "foliage_constant" => Self::FoliageConstant,
            "foliage_evergreen_constant" => Self::FoliageEvergreenConstant,
            "foliage_birch_constant" => Self::FoliageBirchConstant,
            "water" => Self::Water,
            "stem_age" => Self::StemAge,
            "redstone_power" => Self::RedstonePower,
            "tint_index_negative" => Self::TintIndexNegative,
            "unclassified" => Self::Unclassified,
            _ => return None,
        })
    }
}

/// One `BlockColors.createDefault()` registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TintProvider {
    pub blocks: Vec<String>,
    pub kinds: Vec<TintKind>,
    /// Lambda integer constants in bytecode order, alpha stripped (`0xRRGGBB`).
    pub constants: Vec<u32>,
    pub tint_index_gated: bool,
    pub returns_missing: bool,
}

impl TintProvider {
    /// How the tint resolves. Kind names follow the vanilla callee that
    /// produced them, so the order here is precedence, not bytecode order.
    pub fn source(&self) -> TintSource {
        let has = |kind: TintKind| self.kinds.contains(&kind);
        if has(TintKind::RedstonePower) {
            return TintSource::RedstonePower;
        }
        if has(TintKind::StemAge) {
            return TintSource::StemAge;
        }
        if has(TintKind::Grass) || has(TintKind::GrassConstant) {
            return TintSource::Biome(BiomeTint::Grass);
        }
        if has(TintKind::Foliage) || has(TintKind::FoliageConstant) {
            return TintSource::Biome(BiomeTint::Foliage);
        }
        if has(TintKind::FoliageBirchConstant) {
            return TintSource::Constant(FOLIAGE_BIRCH);
        }
        if has(TintKind::FoliageEvergreenConstant) {
            return TintSource::Constant(FOLIAGE_EVERGREEN);
        }
        if has(TintKind::Water) {
            return TintSource::Biome(BiomeTint::Water);
        }
        if has(TintKind::Constant) {
            // Constants arrive in bytecode order. The one multi-constant
            // registration is `lily_pad`, `fhq.b`: `world == null ? 0x71C35C :
            // 0x208030`, so the in-world answer is the last one.
            return match self.constants.last() {
                Some(rgb) => TintSource::Constant(*rgb),
                None => TintSource::Unsupported,
            };
        }
        TintSource::Unsupported
    }
}

/// One `DyeColor` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dye {
    pub id: u8,
    pub name: String,
    /// `DyeColor`'s diffuse colour int: what `getTextureDiffuseColors()` divides
    /// by 255, and what bed/shulker/llama sheets are parameterised by.
    pub srgb: u32,
}

/// Which vanilla `ItemColor` implementation one registration selects.
///
/// The names are the artifact's (`item_color_providers[].kind`), and the type is
/// closed on purpose: a `kind` the extractor starts emitting has to be handled
/// here and in the GPU crate's provider switch, instead of silently reading as
/// "no tint". The algorithms live in `megu_client_gpu::item_visuals_3d`; this
/// enum only carries the row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemColorProviderKind {
    /// `DyedItemColor.getOrDefault(stack, 0xFFA06540)` at leather's `tintIndex`.
    Dyed,
    /// The same provider on wolf armour's dyed layer (`tintIndex == 1`, default 0).
    WolfArmor,
    /// `PotionContents.getColor()` or its empty-contents fallback.
    Potion,
    /// `SpawnEggItem.getColor(tintIndex)`: background, then highlight.
    SpawnEgg,
    /// `FireworkExplosion.getColors()`'s per-channel mean.
    Firework,
    /// `MapItemColor.rgb()` of the `minecraft:map_color` component.
    Map,
    /// `GrassColor`'s answer, including the colormap default.
    Grass,
    /// `FoliageColor`'s answer (default, evergreen, birch or mangrove).
    Foliage,
    /// `BlockColors.getColor(state, null, null, tintIndex)` for the item's block.
    BlockTint,
    /// A colour the provider answers unconditionally.
    Constant,
}

impl ItemColorProviderKind {
    /// The name the artifact spells this kind with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dyed => "dyed",
            Self::WolfArmor => "wolf_armor",
            Self::Potion => "potion",
            Self::SpawnEgg => "spawn_egg",
            Self::Firework => "firework",
            Self::Map => "map",
            Self::Grass => "grass",
            Self::Foliage => "foliage",
            Self::BlockTint => "block_tint",
            Self::Constant => "constant",
        }
    }

    /// Parse the artifact's kind name.
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Dyed,
            Self::WolfArmor,
            Self::Potion,
            Self::SpawnEgg,
            Self::Firework,
            Self::Map,
            Self::Grass,
            Self::Foliage,
            Self::BlockTint,
            Self::Constant,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == name)
    }
}

/// One `ItemColors.createDefault()` registration, as the jar's bytecode states it.
///
/// Vanilla's item tint registry is content, not an algorithm: which item id takes
/// which provider, the `tintIndex` that provider owns and the colour it answers
/// when the stack carries no component are all literals in `fhu.a(fhq)` and the
/// lambdas it bootstraps. They are read from the pinned jar by
/// `tools/vanilla_graphics_facts.py`, so no consumer carries them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemColorProvider {
    /// Every item id this registration covers, sorted.
    pub items: Vec<String>,
    pub kind: ItemColorProviderKind,
    /// The one `tintIndex` the provider owns; `None` when it owns every index.
    pub gate: Option<u32>,
    /// `0xAARRGGBB` the provider answers with no colour component.
    pub default_argb: u32,
    /// Second colour of a two-colour provider (spawn eggs only).
    pub highlight_argb: Option<u32>,
    /// The bytecode this row was derived from, for a diagnostic.
    pub source: String,
}

/// `item_color_providers`: every vanilla item tint registration.
///
/// Empty when the artifact predates the section — [`VisualFacts::item_color_providers_present`]
/// distinguishes that from an artifact that genuinely registers nothing, so an
/// untinted icon is never mistaken for vanilla.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemColorProviders {
    rows: Vec<ItemColorProvider>,
    by_item: BTreeMap<String, usize>,
}

impl ItemColorProviders {
    /// Every registration, in the artifact's order.
    pub fn rows(&self) -> &[ItemColorProvider] {
        &self.rows
    }

    /// The registration covering one item id.
    pub fn for_item(&self, item: &str) -> Option<&ItemColorProvider> {
        self.by_item.get(item).map(|index| &self.rows[*index])
    }

    /// Number of registrations.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// `true` when no registration is present.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Number of item ids covered.
    pub fn item_count(&self) -> usize {
        self.by_item.len()
    }
}

/// One chunk pass `ItemBlockRenderTypes.getChunkRenderType` can answer with.
///
/// The variants are the `RenderType` constants the jar's chunk path returns,
/// named the way the artifact spells them (`CUTOUT_MIPPED` -> `cutout_mipped`).
/// The set is closed on purpose: a pass the extractor starts emitting has to be
/// handled here, instead of quietly rendering as something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkRenderLayer {
    /// `RenderType.solid()`: no alpha test.
    Solid,
    /// `RenderType.cutoutMipped()`: the 0.5 alpha test on dilated mips.
    CutoutMipped,
    /// `RenderType.cutout()`: the 0.1 alpha test.
    Cutout,
    /// `RenderType.translucent()`: blended, drawn after the opaque passes.
    Translucent,
    /// `RenderType.tripwire()`: the tripwire block's own pass, a translucent
    /// sheet with the mipmapped block sheet. The mesh has no separate tripwire
    /// layer and `tripwire`'s own model is empty (its geometry is a block
    /// entity), so a consumer maps it to the cutout family and draws nothing.
    Tripwire,
}

impl ChunkRenderLayer {
    /// The name the artifact spells this pass with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::CutoutMipped => "cutout_mipped",
            Self::Cutout => "cutout",
            Self::Translucent => "translucent",
            Self::Tripwire => "tripwire",
        }
    }

    /// Parse the artifact's pass name, refusing anything this reader cannot
    /// render rather than reading it as solid.
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Solid,
            Self::CutoutMipped,
            Self::Cutout,
            Self::Translucent,
            Self::Tripwire,
        ]
        .into_iter()
        .find(|layer| layer.as_str() == name)
    }
}

/// `block_render_types`: the chunk pass every vanilla block and fluid renders
/// through, as `ItemBlockRenderTypes` states it.
///
/// Vanilla owns this in the client's own registry: `TYPE_BY_BLOCK` is content
/// (309 blocks), `TYPE_BY_FLUID` is two, the `LeavesBlock` rule is a class test
/// with a fancy/fast answer, and everything else falls through to `solid`. A
/// Java-free client cannot execute `getChunkRenderType`, so this indexes what
/// the generator read out of the pinned jar; no block id appears in this file,
/// and a block the table does not describe answers the extracted default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockRenderTypes {
    by_block: BTreeMap<String, ChunkRenderLayer>,
    fluids: BTreeMap<String, ChunkRenderLayer>,
    leaves: BTreeSet<String>,
    leaves_fancy: ChunkRenderLayer,
    leaves_fast: ChunkRenderLayer,
    default: ChunkRenderLayer,
}

impl BlockRenderTypes {
    /// The pass vanilla answers for one block, or `None` when this document
    /// carries no `TYPE_BY_BLOCK` row for it.
    ///
    /// `block` may be spelled `"glass"` or `"minecraft:glass"`; a property list
    /// (`"oak_leaves[distance=7,…]"`) has to be stripped by the caller, because
    /// the base name is what the registry keys on.
    pub fn layer(&self, block: &str) -> Option<ChunkRenderLayer> {
        self.by_block.get(short_id(block)).copied()
    }

    /// `getChunkRenderType(block)`: the `LeavesBlock` rule first, then
    /// `TYPE_BY_BLOCK`, then the extracted default.
    ///
    /// The rule's fancy arm is the one this client renders (`renderCutout` is
    /// on, which is vanilla's own default); [`leaves_rule`](Self::leaves_rule)
    /// carries the fast answer for a caller that models the setting.
    pub fn chunk_layer(&self, block: &str) -> ChunkRenderLayer {
        if self.is_leaves(block) {
            return self.leaves_fancy;
        }
        self.layer(block).unwrap_or(self.default)
    }

    /// `block instanceof LeavesBlock`.
    pub fn is_leaves(&self, block: &str) -> bool {
        self.leaves.contains(short_id(block))
    }

    /// `TYPE_BY_FLUID`: the pass a fluid's own surface renders through.
    pub fn fluid_layer(&self, fluid: &str) -> Option<ChunkRenderLayer> {
        self.fluids.get(short_id(fluid)).copied()
    }

    /// The `LeavesBlock` family, in id order.
    pub fn leaves_blocks(&self) -> &BTreeSet<String> {
        &self.leaves
    }

    /// `(fancy, fast)`: what the leaves rule answers for each graphics mode.
    pub fn leaves_rule(&self) -> (ChunkRenderLayer, ChunkRenderLayer) {
        (self.leaves_fancy, self.leaves_fast)
    }

    /// The pass vanilla answers for a block it does not list.
    pub fn default_layer(&self) -> ChunkRenderLayer {
        self.default
    }

    /// Every `TYPE_BY_BLOCK` row, in block id order.
    pub fn blocks(&self) -> impl Iterator<Item = (&str, ChunkRenderLayer)> + '_ {
        self.by_block
            .iter()
            .map(|(block, layer)| (block.as_str(), *layer))
    }

    /// Number of `TYPE_BY_BLOCK` rows.
    pub fn len(&self) -> usize {
        self.by_block.len()
    }

    /// `true` when the document lists no block.
    pub fn is_empty(&self) -> bool {
        self.by_block.is_empty()
    }
}

/// `"minecraft:glass"` -> `"glass"`; the artifact keys on registry paths.
fn short_id(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// Vanilla's three `MobEffectCategory` constants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

/// One `MobEffects.<clinit>` row, in registry order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effect {
    pub id: String,
    pub sprite: String,
    pub category: EffectCategory,
    /// The effect's particle colour (`new MobEffect(name, category, color)`).
    pub rgb: u32,
}

/// Vanilla `UseAnim` values, in the enum's own order.
///
/// The artifact spells them with the constant names, so an animation this
/// client does not model is refused instead of silently reading as `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UseAnim {
    #[default]
    None,
    Eat,
    Drink,
    Block,
    Bow,
    Spear,
    Crossbow,
    Spyglass,
    TootHorn,
    Brush,
}

impl UseAnim {
    /// The vanilla constant name, exactly as the artifact records it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Eat => "EAT",
            Self::Drink => "DRINK",
            Self::Block => "BLOCK",
            Self::Bow => "BOW",
            Self::Spear => "SPEAR",
            Self::Crossbow => "CROSSBOW",
            Self::Spyglass => "SPYGLASS",
            Self::TootHorn => "TOOT_HORN",
            Self::Brush => "BRUSH",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "NONE" => Self::None,
            "EAT" => Self::Eat,
            "DRINK" => Self::Drink,
            "BLOCK" => Self::Block,
            "BOW" => Self::Bow,
            "SPEAR" => Self::Spear,
            "CROSSBOW" => Self::Crossbow,
            "SPYGLASS" => Self::Spyglass,
            "TOOT_HORN" => Self::TootHorn,
            "BRUSH" => Self::Brush,
            _ => return None,
        })
    }
}

/// One item's `ItemStack.getUseDuration` and `Item.getUseAnimation`, with the
/// bytecode the tick count was derived from.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemUse {
    /// `ItemStack.getUseDuration` in ticks.
    pub use_ticks: f32,
    pub use_anim: UseAnim,
    /// The vanilla callee and operands the row was derived from, carried so a
    /// duration can always be traced back to its class.
    pub source: String,
}

/// The `minecraft:food` eat-seconds defaults the artifact derived.
#[derive(Clone, Debug, PartialEq)]
pub struct FoodEatSeconds {
    /// `FoodProperties.Builder`'s default: the plain food's `1.6` seconds.
    pub default_eat_seconds: f32,
    /// What `FoodProperties.Builder.fast()` writes: `0.8` seconds.
    pub fast_eat_seconds: f32,
    /// The rule the derived food rows apply, as the generator spells it out
    /// (`trunc(eat_seconds * 20)`).
    pub ticks_rule: String,
}

impl FoodEatSeconds {
    /// `(int) (eat_seconds * 20f)`: the ticks a food's component implies,
    /// before any class override. `fast` selects the `fast()` default.
    pub fn ticks(&self, fast: bool) -> u32 {
        let seconds = if fast {
            self.fast_eat_seconds
        } else {
            self.default_eat_seconds
        };
        (seconds * 20.0) as u32
    }
}

/// One enchantment's `minecraft:crossbow_charge_time` contribution, as the
/// shipped enchantment JSON declares it (`minecraft:linear`).
#[derive(Clone, Debug, PartialEq)]
pub struct ChargeTimeReduction {
    pub enchantment: String,
    pub base: f32,
    pub per_level_above_first: f32,
    pub max_level: i64,
}

/// `item_use` + `crossbow_charge_enchantments`: the per-item answers to
/// `ItemStack.getUseDuration` and `Item.getUseAnimation`.
///
/// Vanilla owns these in item *code* — the `minecraft:food` component's
/// `eat_seconds * 20` for a plain consumable and a per-class override for every
/// consumable and chargeable tool (`HoneyBottleItem` returns 40 where its food
/// would give 32, `PotionItem` 32, `BowItem` 72000, `CrossbowItem` its charge
/// duration plus 3). A Java-free client cannot execute that code, so this type
/// indexes what the generator derived from the pinned jar; no item id appears
/// here, and an item the table does not describe has no duration rather than a
/// guessed one.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemUseFacts {
    food: FoodEatSeconds,
    /// `CrossbowItem.getChargeDuration` with no charge-time modifier applied.
    crossbow_charge_seconds: f32,
    /// `Mth.floor(charge_seconds * 20)`: the divisor the hand's crossbow branch
    /// uses at rest.
    crossbow_charge_ticks: f32,
    /// `CrossbowItem.getUseDuration` is the charge duration plus this tail.
    crossbow_use_extra_ticks: f32,
    charge_time_reductions: Vec<ChargeTimeReduction>,
    /// Items whose `getUseDuration` reads the stack's own component data (the
    /// goat horn's `minecraft:instrument`), so no tick count can be derived
    /// without that stack. Vanilla's value with the component absent is 0, which
    /// is what an absent row already means.
    stack_dependent: Vec<String>,
    entries: BTreeMap<String, ItemUse>,
}

impl ItemUseFacts {
    /// The `minecraft:food` eat-seconds rule and its two defaults.
    pub fn food(&self) -> &FoodEatSeconds {
        &self.food
    }

    /// `CrossbowItem.getChargeDuration` before any charge-time modifier.
    pub fn crossbow_charge_seconds(&self) -> f32 {
        self.crossbow_charge_seconds
    }

    /// `Mth.floor(crossbow_charge_seconds * 20)`, the unenchanted divisor.
    pub fn crossbow_charge_ticks(&self) -> f32 {
        self.crossbow_charge_ticks
    }

    /// The tail `CrossbowItem.getUseDuration` adds to the charge duration.
    pub fn crossbow_use_extra_ticks(&self) -> f32 {
        self.crossbow_use_extra_ticks
    }

    /// Every `minecraft:crossbow_charge_time` effect the artifact ships.
    pub fn charge_time_reductions(&self) -> &[ChargeTimeReduction] {
        &self.charge_time_reductions
    }

    /// The artifact row for `item_id` (`minecraft:apple`), if it has one.
    pub fn get(&self, item_id: &str) -> Option<&ItemUse> {
        self.entries.get(item_id)
    }

    /// `ItemStack.getUseDuration` for `item_id`, or `None` when the item has no
    /// duration (vanilla's default is 0 and such items are absent from the
    /// artifact by construction).
    pub fn use_duration_ticks(&self, item_id: &str) -> Option<f32> {
        self.get(item_id).map(|row| row.use_ticks)
    }

    /// `Item.getUseAnimation` for `item_id`, `UseAnim::None` when unresolved.
    pub fn use_anim(&self, item_id: &str) -> UseAnim {
        self.get(item_id).map_or(UseAnim::None, |row| row.use_anim)
    }

    /// Items the artifact carries, for tests and diagnostics.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `true` when the item's duration is stack component data this client does
    /// not carry (vanilla's own default for such a stack is 0).
    pub fn is_stack_dependent(&self, item_id: &str) -> bool {
        self.stack_dependent.iter().any(|id| id == item_id)
    }

    /// The stack-dependent ids the artifact lists.
    pub fn stack_dependent(&self) -> &[String] {
        &self.stack_dependent
    }

    /// `CrossbowItem.getChargeDuration` for a stack whose `quick_charge` is at
    /// `level`: `Mth.floor(modifyCrossbowChargingTime(stack, entity, base) * 20)`
    /// where each `minecraft:crossbow_charge_time` effect adds its linear curve,
    /// clamped at zero.
    ///
    /// Not wired into the hand yet: the client's held-item mirror carries the
    /// item id only, so the stack's `minecraft:enchantments` component (and
    /// therefore the level) is not available. Level 0 is the wired value.
    pub fn crossbow_charge_ticks_for(&self, level: u32) -> f32 {
        let mut seconds = self.crossbow_charge_seconds;
        for reduction in &self.charge_time_reductions {
            let level = i64::from(level).min(reduction.max_level);
            if level <= 0 {
                continue;
            }
            seconds += reduction.base + reduction.per_level_above_first * (level - 1) as f32;
        }
        (seconds.max(0.0) * 20.0).floor()
    }
}
/// One `ModelBakery` static `Material`: the atlas field it is built against and
/// the sprite name it wraps.
///
/// These are the sheets vanilla's own renderers sample outside the model JSON
/// pipeline — `EntityRenderDispatcher.renderFlame` reads `FIRE_0`/`FIRE_1`
/// directly — so a renderer that needs one has no model file to resolve it
/// from, and no business carrying the sprite path itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelMaterial {
    /// The mapped static field the material's atlas comes from, e.g.
    /// `TextureAtlas.LOCATION_BLOCKS`.
    pub atlas: String,
    /// The sprite name inside that atlas, e.g. `block/fire_0`.
    pub sprite: String,
}

/// One atlas's resolved `SpriteSourceList`: the sprite ids the jar's atlas
/// publishes, the `textures/`-relative member each one names, and the suffix
/// list of any `paletted_permutations` source.
///
/// `sprites` and `texture_members` are parallel: `particle/generic_0` is the
/// member for sprite id `generic_0` under the `particles` atlas, and
/// `gui/sprites/advancements/box_obtained` the member for
/// `advancements/box_obtained` under `gui`. A loader keys a pack member by the
/// latter; a UI seam keys a sprite by the former.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AtlasFacts {
    sprites: Vec<String>,
    texture_members: Vec<String>,
    permutations: Vec<String>,
}

impl AtlasFacts {
    /// Atlas-relative sprite ids, in the order the artifact resolved them.
    pub fn sprites(&self) -> &[String] {
        &self.sprites
    }

    /// `textures/`-relative member path for each entry of
    /// [`sprites`](Self::sprites), same index.
    pub fn texture_members(&self) -> &[String] {
        &self.texture_members
    }

    /// `paletted_permutations` suffixes — the armor-trim materials for
    /// `armor_trims`. A permutation resolves no sprites of its own, so an
    /// atlas may carry these and no `sprites`.
    pub fn permutations(&self) -> &[String] {
        &self.permutations
    }
}

/// The parsed artifact.
#[derive(Debug)]
pub struct VisualFacts {
    source: FactsSource,
    dyes: Vec<Dye>,
    dye_by_name: BTreeMap<String, u8>,
    dyed_entity_textures: BTreeMap<String, BTreeMap<String, String>>,
    effects: Vec<Effect>,
    effect_by_name: BTreeMap<String, i32>,
    wire_rgb: [u32; 16],
    tint_providers: Vec<TintProvider>,
    tint_by_block: BTreeMap<String, usize>,
    item_use: ItemUseFacts,
    item_colors: ItemColorProviders,
    /// `false` for an artifact generated before `item_color_providers` existed:
    /// the rows are empty and every consumer reports the gap.
    item_colors_present: bool,
    model_materials: BTreeMap<String, ModelMaterial>,
    atlases: BTreeMap<String, AtlasFacts>,
    firework: FireworkFacts,
    block_render_types: BlockRenderTypes,
    /// `false` for an artifact generated before `block_render_types` existed:
    /// the table is empty and every consumer renders the documented no-fact
    /// path instead of inventing a pass.
    block_render_types_present: bool,
}

impl VisualFacts {
    /// Parse and validate one artifact document.
    pub fn parse(text: &str, path: &Path) -> Result<Self, FactsError> {
        let root = parse_json_with_limits(text, JSON_LIMITS, true)
            .map_err(|error| FactsError::new(format!("not valid JSON: {error}")))?;
        if !matches!(root, JsonValue::Object(_)) {
            return Err(FactsError::new("top level is not an object"));
        }
        let format = number(&root, "format")?;
        if format != SUPPORTED_FORMAT {
            return Err(FactsError::new(format!(
                "format {format} is not the supported {SUPPORTED_FORMAT}"
            )));
        }
        let minecraft = string(&root, "minecraft")?.to_owned();
        if minecraft != MINECRAFT {
            return Err(FactsError::new(format!(
                "artifact is for minecraft {minecraft}, expected {MINECRAFT}"
            )));
        }
        let generated_by = string(&root, "generated_by")?.to_owned();
        if generated_by != GENERATOR {
            return Err(FactsError::new(format!(
                "artifact was generated by {generated_by:?}, expected {GENERATOR}"
            )));
        }
        let extractor_version = number(&root, "extractor_version")?;
        if extractor_version != SUPPORTED_EXTRACTOR_VERSION {
            return Err(FactsError::new(format!(
                "extractor_version {extractor_version} is not the supported {SUPPORTED_EXTRACTOR_VERSION}"
            )));
        }
        let jar_sha1 = string(&root, "jar_sha1")?.to_owned();
        if jar_sha1 != CLIENT_JAR_SHA1 {
            return Err(FactsError::new(format!(
                "artifact was derived from jar {jar_sha1}, this client reads {CLIENT_JAR_SHA1}"
            )));
        }
        let source = FactsSource {
            path: path.to_path_buf(),
            format,
            minecraft,
            generated_by,
            extractor_version,
            jar_sha1,
            mappings_sha256: root
                .get("mappings_sha256")
                .and_then(JsonValue::as_str)
                .map(str::to_owned),
        };
        // Every section we read has to name its derivation: that is the whole
        // point of the artifact, so a hand-assembled table is refused.
        let derivation = root
            .get("derivation")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| FactsError::new("no derivation map"))?;
        for section_name in [
            "dyes",
            "mob_effects",
            "dyed_entity_textures",
            "redstone_wire_tint",
            "block_tint_providers",
            "item_use",
            "crossbow_charge_enchantments",
            "model_materials",
            "firework",
        ] {
            section(&root, derivation, section_name)?;
        }

        let (dyes, dye_by_name) = parse_dyes(section(&root, derivation, "dyes")?)?;
        let (effects, effect_by_name) = parse_effects(section(&root, derivation, "mob_effects")?)?;
        let dyed_entity_textures =
            parse_dyed_textures(section(&root, derivation, "dyed_entity_textures")?)?;
        let wire_rgb = parse_wire(section(&root, derivation, "redstone_wire_tint")?)?;
        let (tint_providers, tint_by_block) =
            parse_tint_providers(section(&root, derivation, "block_tint_providers")?)?;
        let item_use = parse_item_use(
            section(&root, derivation, "item_use")?,
            section(&root, derivation, "crossbow_charge_enchantments")?,
        )?;
        let model_materials =
            parse_model_materials(section(&root, derivation, "model_materials")?)?;
        let atlases = match root.get("atlas_sources") {
            Some(value) => {
                // Present, so it has to be as provenance-checked as the rest:
                // the artifact names the derivation tier for it.
                let named = derivation.iter().any(|(name, tier)| {
                    name == "atlas_sources" && tier.as_str().is_some_and(|text| !text.is_empty())
                });
                if !named {
                    return Err(FactsError::new("section atlas_sources names no derivation"));
                }
                parse_atlas_sources(value)?
            }
            // Absent in an artifact generated before the section existed: the
            // document stays readable, and [`atlas`](VisualFacts::atlas) answers
            // `None` so a consumer reports the gap instead of inventing ids.
            None => BTreeMap::new(),
        };
        let firework = parse_firework(section(&root, derivation, "firework")?)?;
        // `item_color_providers` is additive: an artifact written before the
        // section existed stays readable, and `item_color_providers_present`
        // makes the gap observable instead of leaving untinted item icons that
        // look like vanilla's.
        let (item_colors, item_colors_present) = match root.get("item_color_providers") {
            Some(value) => {
                let named = derivation.iter().any(|(name, tier)| {
                    name == "item_color_providers"
                        && tier.as_str().is_some_and(|text| !text.is_empty())
                });
                if !named {
                    return Err(FactsError::new(
                        "section item_color_providers names no derivation",
                    ));
                }
                (parse_item_colors(value)?, true)
            }
            None => (ItemColorProviders::default(), false),
        };
        // `block_render_types` is additive in the same way: an artifact written
        // before the section existed still parses, and the presence flag makes
        // the gap observable instead of rendering every block as a solid cube.
        let (block_render_types, block_render_types_present) = match root.get("block_render_types") {
            Some(value) => {
                let named = derivation.iter().any(|(name, tier)| {
                    name == "block_render_types"
                        && tier.as_str().is_some_and(|text| !text.is_empty())
                });
                if !named {
                    return Err(FactsError::new(
                        "section block_render_types names no derivation",
                    ));
                }
                (parse_block_render_types(value)?, true)
            }
            None => (
                BlockRenderTypes {
                    by_block: BTreeMap::new(),
                    fluids: BTreeMap::new(),
                    leaves: BTreeSet::new(),
                    leaves_fancy: ChunkRenderLayer::Solid,
                    leaves_fast: ChunkRenderLayer::Solid,
                    default: ChunkRenderLayer::Solid,
                },
                false,
            ),
        };
        Ok(Self {
            source,
            dyes,
            dye_by_name,
            dyed_entity_textures,
            effects,
            effect_by_name,
            wire_rgb,
            tint_providers,
            tint_by_block,
            item_use,
            item_colors,
            item_colors_present,
            model_materials,
            atlases,
            firework,
            block_render_types,
            block_render_types_present,
        })
    }

    /// Read one artifact from disk.
    pub fn load(path: &Path) -> Result<Self, FactsError> {
        let raw = std::fs::read(path)
            .map_err(|error| FactsError::new(format!("cannot read: {error}")))?;
        let text = std::str::from_utf8(&raw)
            .map_err(|error| FactsError::new(format!("not UTF-8: {error}")))?;
        Self::parse(text, path)
    }

    pub fn source(&self) -> &FactsSource {
        &self.source
    }

    /// `DyeColor` ordinal for a serialized dye name (`"light_blue"` -> `3`).
    pub fn dye_ordinal(&self, name: &str) -> Option<u8> {
        self.dye_by_name.get(name).copied()
    }

    /// Serialized dye name for an ordinal.
    pub fn dye_name(&self, ordinal: u8) -> Option<&str> {
        self.dyes
            .get(usize::from(ordinal))
            .map(|dye| dye.name.as_str())
    }

    /// `DyeColor`'s diffuse colour, `0xRRGGBB`.
    pub fn dye_srgb(&self, name: &str) -> Option<u32> {
        self.dye_ordinal(name)
            .map(|ordinal| self.dyes[usize::from(ordinal)].srgb)
    }

    /// Every dye in declaration order.
    pub fn dyes(&self) -> &[Dye] {
        &self.dyes
    }

    /// One dye-parameterised entity texture stem (`entity/bed/white`).
    pub fn dyed_entity_texture(&self, family: &str, dye: &str) -> Option<&str> {
        self.dyed_entity_textures
            .get(family)?
            .get(dye)
            .map(String::as_str)
    }

    /// `(dye, texture stem)` for every dye of one family, in declaration order.
    pub fn dyed_entity_textures(&self, family: &str) -> Vec<(&str, &str)> {
        let Some(entries) = self.dyed_entity_textures.get(family) else {
            return Vec::new();
        };
        self.dyes
            .iter()
            .filter_map(|dye| {
                entries
                    .get(&dye.name)
                    .map(|stem| (dye.name.as_str(), stem.as_str()))
            })
            .collect()
    }

    /// The effect at one registry id.
    pub fn effect(&self, id: i32) -> Option<&Effect> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.effects.get(index))
    }

    /// Serialized effect name for one registry id.
    pub fn effect_name(&self, id: i32) -> Option<&str> {
        self.effect(id).map(|effect| effect.id.as_str())
    }

    /// The effect's icon sprite id (`textures/mob_effect/<sprite>.png`).
    pub fn effect_sprite(&self, id: i32) -> Option<&str> {
        self.effect(id).map(|effect| effect.sprite.as_str())
    }

    /// Whether `MobEffectCategory` says the effect is beneficial.
    pub fn effect_is_beneficial(&self, id: i32) -> Option<bool> {
        self.effect(id)
            .map(|effect| effect.category == EffectCategory::Beneficial)
    }

    /// Every effect's icon sprite id, in registry order.
    pub fn effect_sprites(&self) -> impl Iterator<Item = &str> {
        self.effects.iter().map(|effect| effect.sprite.as_str())
    }

    /// Registry id for one serialized effect name.
    pub fn effect_ordinal(&self, name: &str) -> Option<i32> {
        self.effect_by_name.get(name).copied()
    }

    /// `RedStoneWireBlock.getColorForPower(power)`, `0xRRGGBB`.
    pub fn wire_color(&self, power: u8) -> Option<u32> {
        self.wire_rgb.get(usize::from(power)).copied()
    }

    /// All 16 wire power colours.
    pub fn wire_colors(&self) -> &[u32; 16] {
        &self.wire_rgb
    }

    /// The `BlockColors` registration for one block, by short name
    /// (`"grass_block"`) or namespaced name.
    pub fn tint_provider(&self, block: &str) -> Option<&TintProvider> {
        let short = block.rsplit(':').next().unwrap_or(block);
        self.tint_by_block
            .get(short)
            .map(|index| &self.tint_providers[*index])
    }

    /// How one block's tint resolves, or `None` when the jar registers none.
    pub fn tint_source(&self, block: &str) -> Option<TintSource> {
        self.tint_provider(block).map(TintProvider::source)
    }

    /// One `ModelBakery` static `Material`, keyed by the lowercased field name
    /// the artifact emits (`"fire_0"` for `ModelBakery.FIRE_0`).
    pub fn model_material(&self, name: &str) -> Option<&ModelMaterial> {
        self.model_materials.get(name)
    }

    /// `FireworkExplosion$Shape` table: ids, serialized names and each shape's
    /// spawn parameters, as `FireworkParticles$Starter.tick` dispatches them.
    pub fn firework(&self) -> &FireworkFacts {
        &self.firework
    }

    /// Every `ModelBakery` material the artifact carries.
    pub fn model_materials(&self) -> impl Iterator<Item = (&str, &ModelMaterial)> {
        self.model_materials
            .iter()
            .map(|(name, material)| (name.as_str(), material))
    }

    /// Every registration, sorted the way the extractor emits them.
    pub fn tint_providers(&self) -> &[TintProvider] {
        &self.tint_providers
    }

    /// The per-item use duration and animation facts, from the same document.
    pub fn item_use(&self) -> &ItemUseFacts {
        &self.item_use
    }

    /// Every vanilla `ItemColors.createDefault()` registration.
    pub fn item_color_providers(&self) -> &[ItemColorProvider] {
        self.item_colors.rows()
    }

    /// The registration index, for a consumer that asks per item id.
    pub fn item_colors(&self) -> &ItemColorProviders {
        &self.item_colors
    }

    /// The tint registration covering one item id (`"minecraft:grass_block"`).
    pub fn item_color_provider(&self, item: &str) -> Option<&ItemColorProvider> {
        self.item_colors.for_item(item)
    }

    /// `false` when the artifact predates `item_color_providers`.
    ///
    /// Every consumer has to report that state rather than render untinted icons
    /// that look like vanilla's, so the loader logs it once at install time and
    /// the icon path counts it in its resolution report.
    pub fn item_color_providers_present(&self) -> bool {
        self.item_colors_present
    }

    /// Every `ItemBlockRenderTypes` fact the artifact carries.
    pub fn block_render_types(&self) -> &BlockRenderTypes {
        &self.block_render_types
    }

    /// `false` when the artifact predates `block_render_types`.
    ///
    /// The table is empty then, and [`block_render_layer`](Self::block_render_layer)
    /// answers `None` so a consumer renders the documented no-fact path instead
    /// of calling every block solid.
    pub fn block_render_types_present(&self) -> bool {
        self.block_render_types_present
    }

    /// `ItemBlockRenderTypes.getChunkRenderType(state.getBlock())`: which chunk
    /// pass one block renders through.
    ///
    /// `block_name` may be `"glass"` or `"minecraft:glass"`; a property-complete
    /// state name has to be reduced to its block first
    /// ([`crate::world::block_state_base_name`]). `None` means this artifact
    /// carries no `block_render_types` section — never "vanilla lists nothing".
    pub fn block_render_layer(&self, block_name: &str) -> Option<ChunkRenderLayer> {
        self.block_render_types_present
            .then(|| self.block_render_types.chunk_layer(block_name))
    }

    /// `block instanceof LeavesBlock`, from the jar's own class hierarchy.
    pub fn is_leaves_block(&self, block_name: &str) -> bool {
        self.block_render_types.is_leaves(block_name)
    }

    /// One atlas's resolved sources, by atlas name (`paintings`, `gui`,
    /// `particles`, `armor_trims`, …). `None` when the artifact carries no such
    /// atlas, including an artifact generated before `atlas_sources` existed.
    pub fn atlas(&self, name: &str) -> Option<&AtlasFacts> {
        self.atlases.get(name)
    }

    /// Every atlas the artifact resolved, in name order.
    pub fn atlases(&self) -> impl Iterator<Item = (&str, &AtlasFacts)> {
        self.atlases
            .iter()
            .map(|(name, atlas)| (name.as_str(), atlas))
    }

    /// `textures/`-relative members of one atlas — empty when the artifact
    /// carries no such atlas, which is the documented no-fact path.
    pub fn atlas_texture_members(&self, name: &str) -> &[String] {
        self.atlases
            .get(name)
            .map(AtlasFacts::texture_members)
            .unwrap_or_default()
    }

    /// `paletted_permutations` suffixes of one atlas (the armor-trim material
    /// list for `armor_trims`); empty when it carries none.
    pub fn atlas_permutations(&self, name: &str) -> &[String] {
        self.atlases
            .get(name)
            .map(AtlasFacts::permutations)
            .unwrap_or_default()
    }
}

fn number(root: &JsonValue, key: &str) -> Result<u64, FactsError> {
    root.get(key)
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| FactsError::new(format!("{key} is not a non-negative integer")))
}

fn string<'a>(root: &'a JsonValue, key: &str) -> Result<&'a str, FactsError> {
    root.get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| FactsError::new(format!("{key} is not a string")))
}

/// One artifact section, refused unless its derivation map names a tier.
///
/// The tier check and the read happen in one place so a section can never be
/// parsed without proving how it was derived, and a missing section is a
/// reported [`FactsError`] instead of a panic on a hand-edited artifact.
fn section<'a>(
    root: &'a JsonValue,
    derivation: &[(String, JsonValue)],
    name: &str,
) -> Result<&'a JsonValue, FactsError> {
    let named = derivation
        .iter()
        .any(|(key, value)| key == name && value.as_str().is_some_and(|tier| !tier.is_empty()));
    if !named {
        return Err(FactsError::new(format!(
            "section {name} names no derivation"
        )));
    }
    root.get(name)
        .ok_or_else(|| FactsError::new(format!("section {name} is missing")))
}

fn float(root: &JsonValue, key: &str) -> Result<f32, FactsError> {
    let value = root
        .get(key)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| FactsError::new(format!("{key} is not a number")))?;
    if !value.is_finite() {
        return Err(FactsError::new(format!("{key} is not finite")));
    }
    Ok(value as f32)
}

/// [`float`] without the single-precision narrowing: the firework outlines and
/// their scales are `double[][]` in the jar, and rounding them to `f32` here
/// would move every star point.
fn double(root: &JsonValue, key: &str) -> Result<f64, FactsError> {
    let value = root
        .get(key)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| FactsError::new(format!("{key} is not a number")))?;
    if !value.is_finite() {
        return Err(FactsError::new(format!("{key} is not finite")));
    }
    Ok(value)
}

fn hex_color(text: &str, what: &str) -> Result<u32, FactsError> {
    let digits = text
        .strip_prefix('#')
        .filter(|digits| digits.len() == 6 || digits.len() == 8)
        .ok_or_else(|| FactsError::new(format!("{what} {text:?} is not #RRGGBB or #AARRGGBB")))?;
    let value = u32::from_str_radix(digits, 16)
        .map_err(|_| FactsError::new(format!("{what} {text:?} is not hexadecimal")))?;
    Ok(if digits.len() == 8 {
        value & 0x00FF_FFFF
    } else {
        value
    })
}

fn parse_dyes(section: &JsonValue) -> Result<(Vec<Dye>, BTreeMap<String, u8>), FactsError> {
    let entries = section
        .get("entries")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("dyes: no entries array"))?;
    let mut dyes = Vec::with_capacity(entries.len());
    let mut by_name = BTreeMap::new();
    for entry in entries {
        let id = number(entry, "id")?;
        let id = u8::try_from(id).map_err(|_| FactsError::new("dyes: id out of range"))?;
        if usize::from(id) != dyes.len() {
            return Err(FactsError::new("dyes: entries are not in ordinal order"));
        }
        let name = string(entry, "name")?.to_owned();
        let srgb = hex_color(string(entry, "sRGB")?, "dyes: sRGB")?;
        by_name.insert(name.clone(), id);
        dyes.push(Dye { id, name, srgb });
    }
    if dyes.len() != 16 {
        return Err(FactsError::new(format!(
            "dyes: {} entries, expected 16",
            dyes.len()
        )));
    }
    Ok((dyes, by_name))
}

fn parse_effects(section: &JsonValue) -> Result<(Vec<Effect>, BTreeMap<String, i32>), FactsError> {
    let entries = section
        .get("entries")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("mob_effects: no entries array"))?;
    let mut effects = Vec::with_capacity(entries.len());
    let mut by_name = BTreeMap::new();
    for entry in entries {
        let id = string(entry, "id")?.to_owned();
        let sprite = string(entry, "sprite")?.to_owned();
        let category = match string(entry, "category")? {
            "BENEFICIAL" => EffectCategory::Beneficial,
            "HARMFUL" => EffectCategory::Harmful,
            "NEUTRAL" => EffectCategory::Neutral,
            other => {
                return Err(FactsError::new(format!(
                    "mob_effects: {id} has category {other:?}"
                )));
            }
        };
        let rgb = hex_color(string(entry, "rgb")?, "mob_effects: rgb")?;
        by_name.insert(id.clone(), effects.len() as i32);
        effects.push(Effect {
            id,
            sprite,
            category,
            rgb,
        });
    }
    if effects.is_empty() {
        return Err(FactsError::new("mob_effects: no entries"));
    }
    Ok((effects, by_name))
}

fn parse_dyed_textures(
    section: &JsonValue,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, FactsError> {
    let families = section
        .as_object()
        .ok_or_else(|| FactsError::new("dyed_entity_textures: not an object"))?;
    let mut out = BTreeMap::new();
    for (family, body) in families {
        let by_dye = body
            .get("by_dye")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| {
                FactsError::new(format!("dyed_entity_textures: {family} has no by_dye"))
            })?;
        let mut entries = BTreeMap::new();
        for (dye, stem) in by_dye {
            let stem = stem.as_str().ok_or_else(|| {
                FactsError::new(format!(
                    "dyed_entity_textures: {family}/{dye} is not a string"
                ))
            })?;
            entries.insert(dye.clone(), stem.to_owned());
        }
        out.insert(family.clone(), entries);
    }
    for required in ["bed", "shulker"] {
        if out.get(required).is_none_or(BTreeMap::is_empty) {
            return Err(FactsError::new(format!(
                "dyed_entity_textures: no {required} textures"
            )));
        }
    }
    Ok(out)
}

fn parse_model_materials(
    section: &JsonValue,
) -> Result<BTreeMap<String, ModelMaterial>, FactsError> {
    let entries = section
        .as_object()
        .ok_or_else(|| FactsError::new("model_materials: not an object"))?;
    let mut out = BTreeMap::new();
    for (name, body) in entries {
        let atlas = string(body, "atlas")?;
        let sprite = string(body, "sprite")?;
        if atlas.is_empty() || sprite.is_empty() {
            return Err(FactsError::new(format!(
                "model_materials: {name} carries an empty atlas or sprite"
            )));
        }
        out.insert(
            name.clone(),
            ModelMaterial {
                atlas: atlas.to_owned(),
                sprite: sprite.to_owned(),
            },
        );
    }
    if out.is_empty() {
        return Err(FactsError::new("model_materials: no entries"));
    }
    Ok(out)
}

/// `atlas_sources`: atlas name -> the `SpriteSourceList` its `atlases/*.json`
/// declared, resolved by the extractor against the jar's own texture members.
fn parse_atlas_sources(section: &JsonValue) -> Result<BTreeMap<String, AtlasFacts>, FactsError> {
    let entries = section
        .as_object()
        .ok_or_else(|| FactsError::new("atlas_sources: not an object"))?;
    let mut out = BTreeMap::new();
    for (atlas, body) in entries {
        let sources = body
            .get("sources")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| FactsError::new(format!("atlas_sources.{atlas}: no sources")))?;
        let mut facts = AtlasFacts::default();
        let mut seen_sprites: BTreeSet<String> = BTreeSet::new();
        let mut seen_permutations: BTreeSet<String> = BTreeSet::new();
        for source in sources {
            let kind = source.get_str("type").ok_or_else(|| {
                FactsError::new(format!("atlas_sources.{atlas}: a source has no type"))
            })?;
            if kind == "paletted_permutations" {
                let permutations = source
                    .get("permutations")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| {
                        FactsError::new(format!(
                            "atlas_sources.{atlas}: paletted_permutations names no permutations"
                        ))
                    })?;
                for permutation in permutations {
                    let permutation = permutation.as_str().ok_or_else(|| {
                        FactsError::new(format!(
                            "atlas_sources.{atlas}: a permutation is not a string"
                        ))
                    })?;
                    if !is_atlas_path(permutation) {
                        return Err(FactsError::new(format!(
                            "atlas_sources.{atlas}: {permutation:?} is not a sprite id"
                        )));
                    }
                    if seen_permutations.insert(permutation.to_owned()) {
                        facts.permutations.push(permutation.to_owned());
                    }
                }
                continue;
            }
            // A `directory` source names the texture directory it reads
            // (`entity/chest`); a `single` source names its member outright.
            let directory = match kind {
                "directory" => Some(
                    source
                        .get_str("source")
                        .ok_or_else(|| {
                            FactsError::new(format!(
                                "atlas_sources.{atlas}: directory source has no source"
                            ))
                        })?
                        .to_owned(),
                ),
                "single" => None,
                other => {
                    return Err(FactsError::new(format!(
                        "atlas_sources.{atlas}: unknown source type {other:?}"
                    )));
                }
            };
            let Some(sprites) = source.get("sprites").and_then(JsonValue::as_array) else {
                // A directory too large to enumerate carries its count only.
                continue;
            };
            if let Some(count) = source.get("sprite_count").and_then(JsonValue::as_u64) {
                if usize::try_from(count).ok() != Some(sprites.len()) {
                    return Err(FactsError::new(format!(
                        "atlas_sources.{atlas}: sprite_count {count} does not match {} sprites",
                        sprites.len()
                    )));
                }
            }
            let prefix = directory.as_ref().map(|directory| format!("{directory}/"));
            for sprite in sprites {
                let sprite = sprite.as_str().ok_or_else(|| {
                    FactsError::new(format!("atlas_sources.{atlas}: a sprite is not a string"))
                })?;
                if !is_atlas_path(sprite) {
                    return Err(FactsError::new(format!(
                        "atlas_sources.{atlas}: {sprite:?} is not a sprite id"
                    )));
                }
                // The extractor emits the atlas-relative id, so `alban` under
                // `painting` and `entity/chest/normal` under `entity/chest`
                // are both the member their directory plus the id names.
                let member = match &prefix {
                    Some(prefix) if !sprite.starts_with(prefix.as_str()) => {
                        format!("{prefix}{sprite}")
                    }
                    _ => sprite.to_owned(),
                };
                if seen_sprites.insert(member.clone()) {
                    facts.sprites.push(sprite.to_owned());
                    facts.texture_members.push(member);
                }
            }
        }
        out.insert(atlas.clone(), facts);
    }
    Ok(out)
}

/// An atlas sprite id or `textures/`-relative member: lowercase `/`-separated
/// segments, no traversal, no absolute path.
fn is_atlas_path(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.contains('\\')
        && !id.starts_with('/')
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"/_.-".contains(&byte)
        })
        && id
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn parse_firework(section: &JsonValue) -> Result<FireworkFacts, FactsError> {
    let shapes = section
        .get("shapes")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("firework: no shapes array"))?;
    let mut parsed = Vec::with_capacity(shapes.len());
    for entry in shapes {
        let id = entry
            .get("id")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| FactsError::new("firework: a shape carries no id"))?;
        let name = string(entry, "name")?.to_owned();
        let spawn = match string(entry, "spawn")? {
            "ball" => FireworkShapeSpawn::Ball {
                radius: double(entry, "radius")?,
                steps: i32::try_from(
                    entry
                        .get("steps")
                        .and_then(JsonValue::as_i64)
                        .ok_or_else(|| FactsError::new("firework: ball without steps"))?,
                )
                .map_err(|_| FactsError::new("firework: ball steps out of range"))?,
            },
            "shape" => {
                let coords = entry
                    .get("coords")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| {
                        FactsError::new(format!("firework: shape {name} has no outline"))
                    })?;
                let mut points = Vec::with_capacity(coords.len());
                for point in coords {
                    let pair = point.as_array().ok_or_else(|| {
                        FactsError::new(format!("firework: shape {name} has a non-pair point"))
                    })?;
                    if pair.len() != 2 {
                        return Err(FactsError::new(format!(
                            "firework: shape {name} has a point with {} coordinates",
                            pair.len()
                        )));
                    }
                    let values: Vec<f64> = pair.iter().filter_map(JsonValue::as_f64).collect();
                    if values.len() != 2 {
                        return Err(FactsError::new(format!(
                            "firework: shape {name} has a non-numeric point"
                        )));
                    }
                    points.push([values[0], values[1]]);
                }
                FireworkShapeSpawn::Shape {
                    scale: double(entry, "scale")?,
                    coords: points,
                    mirror: entry
                        .get("mirror")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false),
                }
            }
            "burst" => FireworkShapeSpawn::Burst,
            other => {
                return Err(FactsError::new(format!(
                    "firework: shape {name} has unknown spawn family {other:?}"
                )))
            }
        };
        parsed.push(FireworkShape {
            id: i32::try_from(id)
                .map_err(|_| FactsError::new("firework: shape id out of range"))?,
            name,
            spawn,
        });
    }
    FireworkFacts::new(parsed).ok_or_else(|| {
        FactsError::new("firework: the shape table is empty, duplicated or degenerate")
    })
}

fn parse_wire(section: &JsonValue) -> Result<[u32; 16], FactsError> {
    let colors = section
        .get("rgb")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("redstone_wire_tint: no rgb array"))?;
    if colors.len() != 16 {
        return Err(FactsError::new(format!(
            "redstone_wire_tint: {} colours, expected 16",
            colors.len()
        )));
    }
    let mut out = [0u32; 16];
    for (power, color) in colors.iter().enumerate() {
        let color = color
            .as_str()
            .ok_or_else(|| FactsError::new("redstone_wire_tint: colour is not a string"))?;
        out[power] = hex_color(color, "redstone_wire_tint")?;
        // The 16 colours are data, and this formula is the check that the data
        // is the jar's own `fhq.f`/`Mth.color` output rather than an edit.
        // `render_cs` reads the data, never this function.
        let expected = wire_colour(power as u8);
        if out[power] != expected {
            return Err(FactsError::new(format!(
                "redstone_wire_tint: power {power} is {:06X}, the jar formula gives {expected:06X}",
                out[power]
            )));
        }
    }
    Ok(out)
}

/// `RedStoneWireBlock.a(exc[])` + `Mth.color`, in single precision.
///
/// `f = power/15f`, `r = f*0.6f + (f > 0 ? 0.4f : 0.3f)`, `g = clamp(f²*0.7f -
/// 0.5f, 0, 1)`, `b = clamp(f²*0.6f - 0.7f, 0, 1)`, each packed as
/// `Mth.floor(c * 255f)` behind alpha 0. Every intermediate is an `f32`
/// operation, which is what the jar computes in.
fn wire_colour(power: u8) -> u32 {
    let factor = f32::from(power) / 15.0;
    let red = factor * 0.6 + if factor > 0.0 { 0.4 } else { 0.3 };
    let square = factor * factor;
    let green = (square * 0.7 - 0.5).clamp(0.0, 1.0);
    let blue = (square * 0.6 - 0.7).clamp(0.0, 1.0);
    let channel = |component: f32| (component * 255.0) as u32;
    (channel(red) << 16) | (channel(green) << 8) | channel(blue)
}

/// `#AARRGGBB`: an item tint keeps its alpha, so [`hex_color`]'s RGB-only
/// contract is not what this section uses.
fn argb_color(text: &str, what: &str) -> Result<u32, FactsError> {
    let digits = text
        .strip_prefix('#')
        .filter(|digits| digits.len() == 8)
        .ok_or_else(|| FactsError::new(format!("{what} {text:?} is not #AARRGGBB")))?;
    u32::from_str_radix(digits, 16)
        .map_err(|_| FactsError::new(format!("{what} {text:?} is not hexadecimal")))
}

fn parse_block_render_types(section: &JsonValue) -> Result<BlockRenderTypes, FactsError> {
    let layer = |root: &JsonValue, key: &str, what: &str| -> Result<ChunkRenderLayer, FactsError> {
        let name = root
            .get(key)
            .and_then(JsonValue::as_str)
            .ok_or_else(|| FactsError::new(format!("block_render_types: {what} is not a string")))?;
        ChunkRenderLayer::parse(name).ok_or_else(|| {
            FactsError::new(format!(
                "block_render_types: {what} is {name:?}, which is not a chunk pass"
            ))
        })
    };
    let by_block = section
        .get("by_block")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| FactsError::new("block_render_types: no by_block map"))?;
    let mut blocks = BTreeMap::new();
    for (pass, names) in by_block {
        let pass = ChunkRenderLayer::parse(pass).ok_or_else(|| {
            FactsError::new(format!("block_render_types: {pass:?} is not a chunk pass"))
        })?;
        for name in names
            .as_array()
            .ok_or_else(|| FactsError::new("block_render_types: a pass is not an array"))?
        {
            let name = name
                .as_str()
                .ok_or_else(|| FactsError::new("block_render_types: a block is not a string"))?;
            if name.is_empty() || name.contains(':') {
                return Err(FactsError::new(format!(
                    "block_render_types: {name:?} is not a registry path"
                )));
            }
            if blocks.insert(name.to_owned(), pass).is_some() {
                return Err(FactsError::new(format!(
                    "block_render_types: {name} is listed twice"
                )));
            }
        }
    }
    if blocks.is_empty() {
        return Err(FactsError::new("block_render_types: lists no block"));
    }
    let default = layer(section, "default", "the default pass")?;
    let rule = section
        .get("leaves_rule")
        .ok_or_else(|| FactsError::new("block_render_types: no leaves_rule"))?;
    let leaves_fancy = layer(rule, "fancy", "leaves_rule.fancy")?;
    let leaves_fast = layer(rule, "fast", "leaves_rule.fast")?;
    let mut leaves = BTreeSet::new();
    for name in section
        .get("leaves_blocks")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("block_render_types: no leaves_blocks array"))?
    {
        let name = name
            .as_str()
            .ok_or_else(|| FactsError::new("block_render_types: a LeavesBlock is not a string"))?;
        if !leaves.insert(name.to_owned()) {
            return Err(FactsError::new(format!(
                "block_render_types: {name} is a LeavesBlock twice"
            )));
        }
    }
    if leaves.is_empty() {
        return Err(FactsError::new("block_render_types: lists no LeavesBlock"));
    }
    let mut fluids = BTreeMap::new();
    for (fluid, pass) in section
        .get("fluid_render_types")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| FactsError::new("block_render_types: no fluid_render_types map"))?
    {
        let pass = pass.as_str().ok_or_else(|| {
            FactsError::new(format!("block_render_types: fluid {fluid} has no pass"))
        })?;
        let pass = ChunkRenderLayer::parse(pass).ok_or_else(|| {
            FactsError::new(format!("block_render_types: fluid {fluid} pass {pass:?} is not a chunk pass"))
        })?;
        fluids.insert(fluid.clone(), pass);
    }
    if fluids.is_empty() {
        return Err(FactsError::new("block_render_types: lists no fluid pass"));
    }
    // The rule and the table are two halves of the same fact, so a document
    // whose `TYPE_BY_BLOCK` row disagrees with the leaves arm is refused here.
    for name in &leaves {
        if let Some(pass) = blocks.get(name) {
            if *pass != leaves_fancy {
                return Err(FactsError::new(format!(
                    "block_render_types: LeavesBlock {name} is listed as {} but the \
                     leaves rule answers {}",
                    pass.as_str(),
                    leaves_fancy.as_str()
                )));
            }
        }
    }
    Ok(BlockRenderTypes {
        by_block: blocks,
        fluids,
        leaves,
        leaves_fancy,
        leaves_fast,
        default,
    })
}

fn parse_item_colors(section: &JsonValue) -> Result<ItemColorProviders, FactsError> {
    let rows = section
        .as_array()
        .ok_or_else(|| FactsError::new("item_color_providers: not an array"))?;
    let mut providers = ItemColorProviders::default();
    for row in rows {
        let mut items = Vec::new();
        for item in row
            .get("items")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| FactsError::new("item_color_providers: row has no items"))?
        {
            let item = item
                .as_str()
                .ok_or_else(|| FactsError::new("item_color_providers: item is not a string"))?;
            if !item.starts_with("minecraft:") {
                return Err(FactsError::new(format!(
                    "item_color_providers: {item:?} is not a namespaced item id"
                )));
            }
            items.push(item.to_owned());
        }
        if items.is_empty() {
            return Err(FactsError::new("item_color_providers: row covers no item"));
        }
        let kind = row
            .get("kind")
            .and_then(JsonValue::as_str)
            .and_then(ItemColorProviderKind::parse)
            .ok_or_else(|| FactsError::new("item_color_providers: unknown provider kind"))?;
        let gate = match row.get("gate") {
            None | Some(JsonValue::Null) => None,
            Some(gate) => Some(
                gate.as_u64()
                    .filter(|gate| *gate <= u64::from(u32::MAX))
                    .ok_or_else(|| {
                        FactsError::new("item_color_providers: gate is not a tint index")
                    })? as u32,
            ),
        };
        let default_argb = argb_color(
            row.get("default")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| FactsError::new("item_color_providers: row has no default"))?,
            "item_color_providers: default",
        )?;
        let highlight_argb = match row.get("highlight") {
            None | Some(JsonValue::Null) => None,
            Some(highlight) => Some(argb_color(
                highlight.as_str().ok_or_else(|| {
                    FactsError::new("item_color_providers: highlight is not a string")
                })?,
                "item_color_providers: highlight",
            )?),
        };
        let source = row
            .get("source")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| FactsError::new("item_color_providers: row names no derivation"))?;
        let index = providers.rows.len();
        for item in &items {
            if providers.by_item.insert(item.clone(), index).is_some() {
                return Err(FactsError::new(format!(
                    "item_color_providers: {item} is registered twice"
                )));
            }
        }
        providers.rows.push(ItemColorProvider {
            items,
            kind,
            gate,
            default_argb,
            highlight_argb,
            source: source.to_owned(),
        });
    }
    Ok(providers)
}

fn parse_tint_providers(
    section: &JsonValue,
) -> Result<(Vec<TintProvider>, BTreeMap<String, usize>), FactsError> {
    let rows = section
        .as_array()
        .ok_or_else(|| FactsError::new("block_tint_providers: not an array"))?;
    let mut providers = Vec::with_capacity(rows.len());
    let mut by_block = BTreeMap::new();
    for row in rows {
        let blocks = row
            .get("blocks")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| FactsError::new("block_tint_providers: row has no blocks"))?;
        let mut names = Vec::with_capacity(blocks.len());
        for block in blocks {
            let block = block
                .as_str()
                .ok_or_else(|| FactsError::new("block_tint_providers: block is not a string"))?;
            names.push(block.to_owned());
        }
        let mut kinds = Vec::new();
        for kind in row
            .get("kinds")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| FactsError::new("block_tint_providers: row has no kinds"))?
        {
            let kind = kind
                .as_str()
                .and_then(TintKind::parse)
                .ok_or_else(|| FactsError::new("block_tint_providers: unknown tint kind"))?;
            kinds.push(kind);
        }
        let mut constants = Vec::new();
        for constant in row
            .get("constants")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| FactsError::new("block_tint_providers: row has no constants"))?
        {
            let constant = constant
                .as_str()
                .ok_or_else(|| FactsError::new("block_tint_providers: constant is not a string"))?;
            constants.push(hex_color(constant, "block_tint_providers: constant")?);
        }
        let flag = |key: &str| row.get(key).and_then(JsonValue::as_bool).unwrap_or(false);
        let index = providers.len();
        for block in &names {
            by_block.insert(block.clone(), index);
        }
        providers.push(TintProvider {
            blocks: names,
            kinds,
            constants,
            tint_index_gated: flag("tint_index_gate"),
            returns_missing: flag("returns_missing"),
        });
    }
    if providers.is_empty() {
        return Err(FactsError::new("block_tint_providers: no registrations"));
    }
    Ok((providers, by_block))
}

/// `item_use` + `crossbow_charge_enchantments`, validated together because a
/// crossbow row's tick count is its charge curve plus the derived tail.
fn parse_item_use(
    section: &JsonValue,
    charge_section: &JsonValue,
) -> Result<ItemUseFacts, FactsError> {
    let food_block = section
        .get("food")
        .ok_or_else(|| FactsError::new("item_use: no food block"))?;
    let food = FoodEatSeconds {
        default_eat_seconds: float(food_block, "default_eat_seconds")?,
        fast_eat_seconds: float(food_block, "fast_eat_seconds")?,
        ticks_rule: string(food_block, "ticks")?.to_owned(),
    };
    if food.default_eat_seconds <= 0.0 || food.fast_eat_seconds <= 0.0 {
        return Err(FactsError::new(
            "item_use: the food defaults are not positive",
        ));
    }
    // The two defaults are the plain food and the `fast()` one; equal or
    // inverted values mean the derivation lost the distinction.
    if food.default_eat_seconds <= food.fast_eat_seconds {
        return Err(FactsError::new(
            "item_use: the plain food default is not longer than the fast one",
        ));
    }
    if food.ticks_rule.is_empty() {
        return Err(FactsError::new(
            "item_use: the food block names no tick rule",
        ));
    }
    let crossbow = section
        .get("crossbow")
        .ok_or_else(|| FactsError::new("item_use: no crossbow block"))?;
    let crossbow_charge_seconds = float(crossbow, "charge_seconds")?;
    let crossbow_charge_ticks = float(crossbow, "charge_ticks")?;
    let crossbow_use_extra_ticks = float(crossbow, "use_duration_extra_ticks")?;
    if crossbow_charge_seconds <= 0.0
        || crossbow_charge_ticks < 1.0
        || crossbow_use_extra_ticks < 0.0
    {
        return Err(FactsError::new(
            "item_use: the crossbow charge is not a positive duration",
        ));
    }
    let rows = section
        .get("entries")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("item_use: no entries array"))?;
    let mut entries: BTreeMap<String, ItemUse> = BTreeMap::new();
    let mut previous: Option<&str> = None;
    for row in rows {
        let id = string(row, "id")?;
        // The generator emits one sorted, unique row per item; a hand edit that
        // repeats or reorders an id would silently pick a winner.
        if previous.is_some_and(|previous| previous >= id) {
            return Err(FactsError::new(format!(
                "item_use: {id} is out of order or repeated"
            )));
        }
        previous = Some(id);
        let ticks = float(row, "use_ticks")?;
        if ticks <= 0.0 {
            return Err(FactsError::new(format!(
                "item_use: {id} has a non-positive use_ticks"
            )));
        }
        let use_anim = row
            .get("use_anim")
            .and_then(JsonValue::as_str)
            .and_then(UseAnim::parse)
            .ok_or_else(|| FactsError::new(format!("item_use: {id} has no known use_anim")))?;
        let source = string(row, "source")?;
        if source.is_empty() {
            return Err(FactsError::new(format!(
                "item_use: {id} carries no derivation"
            )));
        }
        entries.insert(
            id.to_owned(),
            ItemUse {
                use_ticks: ticks,
                use_anim,
                source: source.to_owned(),
            },
        );
    }
    if entries.is_empty() {
        return Err(FactsError::new("item_use: no entries"));
    }
    let mut stack_dependent = Vec::new();
    for row in section
        .get("stack_dependent")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| FactsError::new("item_use: no stack_dependent array"))?
    {
        let id = string(row, "id")?;
        if entries.contains_key(id) {
            return Err(FactsError::new(format!(
                "item_use: {id} is both resolved and stack-dependent"
            )));
        }
        if string(row, "source")?.is_empty() {
            return Err(FactsError::new(format!(
                "item_use: stack-dependent {id} carries no derivation"
            )));
        }
        stack_dependent.push(id.to_owned());
    }
    stack_dependent.sort();
    stack_dependent.dedup();
    let mut charge_time_reductions = Vec::new();
    for row in charge_section
        .as_array()
        .ok_or_else(|| FactsError::new("crossbow_charge_enchantments: not an array"))?
    {
        if row.get("effect").and_then(JsonValue::as_str) != Some(CROSSBOW_CHARGE_EFFECT) {
            continue;
        }
        // `getChargeDuration` applies every charge-time modifier as an
        // addition. An operation or curve this client cannot reproduce is
        // refused instead of being folded into the linear formula.
        if row.get("operation").and_then(JsonValue::as_str) != Some("minecraft:add") {
            return Err(FactsError::new(format!(
                "{CROSSBOW_CHARGE_EFFECT} uses an operation this client does not model"
            )));
        }
        if row.get("value_type").and_then(JsonValue::as_str) != Some("minecraft:linear") {
            return Err(FactsError::new(format!(
                "{CROSSBOW_CHARGE_EFFECT} uses a value type this client does not model"
            )));
        }
        charge_time_reductions.push(ChargeTimeReduction {
            enchantment: string(row, "enchantment")?.to_owned(),
            base: float(row, "base")?,
            per_level_above_first: float(row, "per_level_above_first")?,
            max_level: row
                .get("max_level")
                .and_then(JsonValue::as_i64)
                .ok_or_else(|| {
                    FactsError::new(format!("{CROSSBOW_CHARGE_EFFECT} has no max_level"))
                })?,
        });
    }
    if charge_time_reductions.is_empty() {
        return Err(FactsError::new(format!(
            "crossbow_charge_enchantments carries no {CROSSBOW_CHARGE_EFFECT} effect"
        )));
    }
    Ok(ItemUseFacts {
        food,
        crossbow_charge_seconds,
        crossbow_charge_ticks,
        crossbow_use_extra_ticks,
        charge_time_reductions,
        stack_dependent,
        entries,
    })
}

/// A process-wide cache slot: either the validated facts or why they are absent.
enum Slot {
    Loaded(&'static VisualFacts),
    Missing(String),
}

static ACTIVE: OnceLock<Slot> = OnceLock::new();

/// Install the facts from one host assets directory, or return the ones already
/// installed. `assets_dir` is the directory that holds the artifact (the
/// repository `assets/`, or `<game dir>/assets`).
pub fn install_from_assets_dir(assets_dir: &Path) -> Option<&'static VisualFacts> {
    match install(&[assets_dir.join(ARTIFACT)]) {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// The process-wide facts, loaded from the standard asset roots on first use.
pub fn active() -> Option<&'static VisualFacts> {
    match install(&[]) {
        Slot::Loaded(facts) => Some(facts),
        Slot::Missing(_) => None,
    }
}

/// Why [`active`] has no facts, once it has been probed.
pub fn unavailable_reason() -> Option<&'static str> {
    match ACTIVE.get() {
        Some(Slot::Missing(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

/// Provenance of the live facts, for a startup diagnostic.
pub fn active_source() -> Option<&'static FactsSource> {
    match ACTIVE.get() {
        Some(Slot::Loaded(facts)) => Some(facts.source()),
        _ => None,
    }
}

fn install(extra: &[PathBuf]) -> &'static Slot {
    ACTIVE.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = extra.to_vec();
        candidates.extend(default_candidates());
        let mut searched: Vec<String> = Vec::new();
        for candidate in candidates {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match VisualFacts::load(&candidate) {
                Ok(facts) => {
                    if !facts.item_color_providers_present() {
                        report(
                            "item_color_providers is absent from this artifact; item icons \
                             render untinted until it is regenerated with \
                             tools/vanilla_graphics_facts.py --write",
                        );
                    }
                    if !facts.block_render_types_present() {
                        report(
                            "block_render_types is absent from this artifact; chunk sections \
                             fall back to the mesher's own pass rules until it is regenerated \
                             with tools/vanilla_graphics_facts.py --write",
                        );
                    }
                    Slot::Loaded(Box::leak(Box::new(facts)))
                }
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    report(&reason);
                    Slot::Missing(reason)
                }
            };
        }
        let reason = format!(
            "{ARTIFACT_RELATIVE} not found (searched {}); tint, dye, dyed-texture and \
             mob-effect facts are unavailable until it is generated",
            searched.join(", ")
        );
        report(&reason);
        Slot::Missing(reason)
    })
}

fn default_candidates() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from(ARTIFACT_RELATIVE),
        PathBuf::from(format!("../{ARTIFACT_RELATIVE}")),
    ];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            paths.push(ancestor.join(ARTIFACT_RELATIVE));
        }
    }
    paths
}

/// One line, once per process: a missing artifact is a defect, not a variant.
fn report(reason: &str) {
    eprintln!("megu-client: client graphics facts: {reason}");
}

// ---------------------------------------------------------------------------
// assets/vanilla_world_facts_1211.json: the world-side facts
// ---------------------------------------------------------------------------

/// World-facts artifact file name, inside the host's `assets/` directory.
pub const WORLD_ARTIFACT: &str = "vanilla_world_facts_1211.json";
/// World-facts artifact path relative to the repository (or game) root.
pub const WORLD_ARTIFACT_RELATIVE: &str = "assets/vanilla_world_facts_1211.json";
/// The generator the world-facts artifact header must name.
pub const WORLD_GENERATOR: &str = "tools/vanilla_world_facts.py";
/// Generator epoch this reader understands for the world-facts artifact. The
/// extractor bumps it on a section shape change, so an artifact from another
/// epoch fails closed instead of being misread.
pub const SUPPORTED_WORLD_EXTRACTOR_VERSION: u64 = 6;

/// The four world sections this reader needs. Each must name its derivation in
/// the artifact, exactly like the graphics sections do: the whole point of the
/// file is that no row here was typed from memory.
const WORLD_SECTIONS: [&str; 4] = [
    "biome_visuals",
    "map_decorations",
    "entity_types",
    "mob_variants",
];

/// One biome's effects colours and climate, straight out of
/// `data/minecraft/worldgen/biome/*.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct BiomeVisual {
    /// `effects.sky_color`, `0xRRGGBB`.
    pub sky_color: i32,
    /// `effects.fog_color`, `0xRRGGBB`.
    pub fog_color: i32,
    /// `effects.water_color`, `0xRRGGBB`.
    pub water_color: i32,
    /// `effects.water_fog_color`, `0xRRGGBB`.
    pub water_fog_color: i32,
    /// `effects.grass_color`, when the biome overrides the colormap.
    pub grass_color_override: Option<i32>,
    /// `effects.foliage_color`, when the biome overrides the colormap.
    pub foliage_color_override: Option<i32>,
    /// `effects.grass_color_modifier`; `"none"` when the biome names none.
    pub grass_color_modifier: String,
    /// `temperature`.
    pub temperature: f32,
    /// `temperature_modifier` (`"none"` or `"frozen"`).
    pub temperature_modifier: String,
    /// `downfall`.
    pub downfall: f32,
    /// `has_precipitation`.
    pub has_precipitation: bool,
}

/// One `MapDecorationTypes` registration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapDecoration {
    /// The `MapDecorationTypes` constant name (`PLAYER`).
    pub constant: String,
    /// Registry id (`minecraft:player`).
    pub id: String,
    /// Sprite name inside `textures/map/decorations/`.
    pub sprite: String,
    /// `MapColor` id the decoration renders with; `-1` for none.
    pub map_color: i32,
    /// `showOnItemFrame` from the record components.
    pub show_on_item_frame: bool,
    /// `trackCount` from the record components.
    pub track_count: bool,
    /// `explorationMapElement`, absent on the registrations that do not set it.
    pub exploration_map_element: Option<bool>,
}

/// One `EntityType` registration's `EntityType.Builder` values.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityTypeFacts {
    /// Registry id (`minecraft:allay`).
    pub id: String,
    /// `sized(width, height)` width.
    pub width: f32,
    /// `sized(width, height)` height.
    pub height: f32,
    /// `eyeHeight`, when the builder sets one.
    pub eye_height: Option<f32>,
    /// `MobCategory` the factory names.
    pub category: String,
    /// `fireImmune()` was called.
    pub fire_immune: bool,
    /// `clientTrackingRange` in chunks (the builder default when unset).
    pub client_tracking_range: i32,
}

/// One variant of one mob family, in registration order.
#[derive(Clone, Debug, PartialEq)]
pub struct MobVariant {
    /// Registry or enum id (`minecraft:pale`).
    pub id: String,
    /// The enum constant or registry key name (`PALE`).
    pub constant: String,
    /// Enum ordinal, for the families that are enums.
    pub ordinal: Option<i32>,
    /// `CatVariant`/`FrogVariant` texture member.
    pub texture: Option<String>,
    /// `Boat.Type`'s plank block.
    pub plank_block: Option<String>,
    /// Data-driven wolf variant assets.
    pub wild_texture: Option<String>,
    /// Data-driven wolf variant assets.
    pub tame_texture: Option<String>,
    /// Data-driven wolf variant assets.
    pub angry_texture: Option<String>,
    /// The `biomes` tag or id a wolf variant selects on.
    pub biomes: Option<String>,
}

/// One mob variant family: a registry (`cat`, `frog`, `wolf`) or an enum
/// (`axolotl`, `boat`, `fox`, ...), in declaration order.
#[derive(Clone, Debug, PartialEq)]
pub struct MobVariantFamily {
    /// The mapped class the rows were read from.
    pub class: String,
    /// `registry` or `enum`.
    pub kind: String,
    /// Number of variants the extractor declared.
    pub count: usize,
    /// The ids the family falls back to when no variant is synced.
    pub spawn_fallback: Vec<String>,
    /// The variants, in registration order.
    pub entries: Vec<MobVariant>,
}

/// The parsed world-facts artifact.
///
/// The world-side sibling of [`VisualFacts`]: per-biome effects colours and
/// climate, the map decoration table, every entity type's dimensions and
/// tracking range, and the mob variant registries in declaration order. A
/// consumer that cannot read a fact renders the documented no-fact path (the
/// default biome colours, no decoration, a default-sized entity), and
/// [`active_world_facts`] answers `None` with
/// [`world_facts_unavailable_reason`] saying why.
#[derive(Debug)]
pub struct WorldFacts {
    source: FactsSource,
    biomes: BTreeMap<String, BiomeVisual>,
    map_decorations: Vec<MapDecoration>,
    decoration_by_id: BTreeMap<String, usize>,
    entity_types: BTreeMap<String, EntityTypeFacts>,
    mob_variants: BTreeMap<String, MobVariantFamily>,
}

impl WorldFacts {
    pub fn source(&self) -> &FactsSource {
        &self.source
    }

    /// One biome's effects colours and climate by registry id
    /// (`minecraft:plains`).
    pub fn biome_visuals(&self, id: &str) -> Option<&BiomeVisual> {
        self.biomes.get(id)
    }

    /// How many biomes the artifact carries.
    pub fn biome_visual_count(&self) -> usize {
        self.biomes.len()
    }

    /// Every biome in registry-id order.
    pub fn biomes(&self) -> impl Iterator<Item = (&str, &BiomeVisual)> {
        self.biomes.iter().map(|(id, visual)| (id.as_str(), visual))
    }

    /// The `index`-th map decoration in `MapDecorationTypes` declaration order.
    pub fn map_decoration(&self, index: usize) -> Option<&MapDecoration> {
        self.map_decorations.get(index)
    }

    /// The map decoration registered under `id` (`minecraft:player`).
    pub fn map_decoration_by_id(&self, id: &str) -> Option<&MapDecoration> {
        self.decoration_by_id
            .get(id)
            .and_then(|index| self.map_decorations.get(*index))
    }

    /// Every map decoration in declaration order.
    pub fn map_decorations(&self) -> &[MapDecoration] {
        &self.map_decorations
    }

    /// One entity type's dimensions, category and tracking range by registry id
    /// (`minecraft:allay`).
    pub fn entity_type(&self, id: &str) -> Option<&EntityTypeFacts> {
        self.entity_types.get(id)
    }

    /// How many entity types the artifact carries.
    pub fn entity_type_count(&self) -> usize {
        self.entity_types.len()
    }

    /// One mob variant family (`cat`, `wolf`, `boat`, ...).
    pub fn mob_variant_family(&self, entity: &str) -> Option<&MobVariantFamily> {
        self.mob_variants.get(entity)
    }

    /// The variant ids a family registers, in declaration order.
    ///
    /// The wire carries a variant as an ordinal or a registry id; a renderer
    /// that needs a name asks here rather than carrying its own enum.
    pub fn mob_variant_names(&self, entity: &str) -> Option<Vec<&str>> {
        Some(
            self.mob_variants
                .get(entity)?
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect(),
        )
    }

    /// One variant of one family by registry id.
    pub fn mob_variant(&self, entity: &str, id: &str) -> Option<&MobVariant> {
        self.mob_variants
            .get(entity)?
            .entries
            .iter()
            .find(|entry| entry.id == id)
    }

    /// Every family, in name order.
    pub fn mob_variants(&self) -> impl Iterator<Item = (&str, &MobVariantFamily)> {
        self.mob_variants
            .iter()
            .map(|(entity, family)| (entity.as_str(), family))
    }
}

impl WorldFacts {
    /// Parse and validate one world-facts document.
    ///
    /// Every provenance pin is a refusal, not a warning: another format,
    /// version, jar or generator epoch answers different colours and
    /// dimensions, so the document is rejected instead of half-read.
    pub fn parse(text: &str, path: &Path) -> Result<Self, FactsError> {
        let root = parse_json_with_limits(text, JSON_LIMITS, true)
            .map_err(|error| FactsError::new(format!("not valid JSON: {error}")))?;
        if !matches!(root, JsonValue::Object(_)) {
            return Err(FactsError::new("top level is not an object"));
        }
        let format = number(&root, "format")?;
        if format != SUPPORTED_FORMAT {
            return Err(FactsError::new(format!(
                "format {format} is not the supported {SUPPORTED_FORMAT}"
            )));
        }
        let minecraft = string(&root, "minecraft")?.to_owned();
        if minecraft != MINECRAFT {
            return Err(FactsError::new(format!(
                "artifact is for minecraft {minecraft}, expected {MINECRAFT}"
            )));
        }
        let generated_by = string(&root, "generated_by")?.to_owned();
        if generated_by != WORLD_GENERATOR {
            return Err(FactsError::new(format!(
                "artifact was generated by {generated_by:?}, expected {WORLD_GENERATOR}"
            )));
        }
        let extractor_version = number(&root, "extractor_version")?;
        if extractor_version != SUPPORTED_WORLD_EXTRACTOR_VERSION {
            return Err(FactsError::new(format!(
                "extractor_version {extractor_version} is not the supported \
                 {SUPPORTED_WORLD_EXTRACTOR_VERSION}"
            )));
        }
        let jar_sha1 = string(&root, "jar_sha1")?.to_owned();
        if jar_sha1 != CLIENT_JAR_SHA1 {
            return Err(FactsError::new(format!(
                "artifact was derived from jar {jar_sha1}, this client reads {CLIENT_JAR_SHA1}"
            )));
        }
        let source = FactsSource {
            path: path.to_path_buf(),
            format,
            minecraft,
            generated_by,
            extractor_version,
            jar_sha1,
            mappings_sha256: root
                .get("mappings_sha256")
                .and_then(JsonValue::as_str)
                .map(str::to_owned),
        };
        let derivation = root
            .get("derivation")
            .and_then(JsonValue::as_object)
            .ok_or_else(|| FactsError::new("no derivation map"))?;
        for section_name in WORLD_SECTIONS {
            section(&root, derivation, section_name)?;
        }

        let biomes = parse_biome_visuals(section(&root, derivation, "biome_visuals")?)?;
        let (map_decorations, decoration_by_id) =
            parse_map_decorations(section(&root, derivation, "map_decorations")?)?;
        let entity_types = parse_entity_types(section(&root, derivation, "entity_types")?)?;
        let mob_variants = parse_mob_variants(section(&root, derivation, "mob_variants")?)?;
        Ok(Self {
            source,
            biomes,
            map_decorations,
            decoration_by_id,
            entity_types,
            mob_variants,
        })
    }

    /// Read one world-facts artifact from disk.
    pub fn load(path: &Path) -> Result<Self, FactsError> {
        let raw = std::fs::read(path)
            .map_err(|error| FactsError::new(format!("cannot read: {error}")))?;
        let text = std::str::from_utf8(&raw)
            .map_err(|error| FactsError::new(format!("not UTF-8: {error}")))?;
        Self::parse(text, path)
    }
}

/// A signed JSON integer field; `map_color` carries `-1` for "none".
fn signed(root: &JsonValue, key: &str) -> Result<i32, FactsError> {
    optional_signed(root, key).ok_or_else(|| FactsError::new(format!("{key} is not an integer")))
}

fn optional_signed(root: &JsonValue, key: &str) -> Option<i32> {
    root.get(key)
        .and_then(JsonValue::as_f64)
        .filter(|value| {
            value.fract() == 0.0 && *value >= f64::from(i32::MIN) && *value <= f64::from(i32::MAX)
        })
        .map(|value| value as i32)
}

fn optional_float(root: &JsonValue, key: &str) -> Option<f32> {
    root.get(key)
        .and_then(JsonValue::as_f64)
        .filter(|value| value.is_finite())
        .map(|value| value as f32)
}

fn flag_field(root: &JsonValue, key: &str) -> Result<bool, FactsError> {
    root.get(key)
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| FactsError::new(format!("{key} is not a boolean")))
}

fn optional_text(root: &JsonValue, key: &str) -> Option<String> {
    root.get(key).and_then(JsonValue::as_str).map(str::to_owned)
}

fn parse_biome_visuals(section: &JsonValue) -> Result<BTreeMap<String, BiomeVisual>, FactsError> {
    let count = number(section, "count")?;
    let entries = section
        .get("entries")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| FactsError::new("biome_visuals: no entries object"))?;
    if entries.len() as u64 != count {
        return Err(FactsError::new(format!(
            "biome_visuals: count {count} disagrees with {} entries",
            entries.len()
        )));
    }
    let mut biomes = BTreeMap::new();
    for (id, entry) in entries {
        if !id.contains(':') {
            return Err(FactsError::new(format!(
                "biome_visuals: {id:?} is not a namespaced id"
            )));
        }
        let visual = BiomeVisual {
            sky_color: signed(entry, "sky_color")?,
            fog_color: signed(entry, "fog_color")?,
            water_color: signed(entry, "water_color")?,
            water_fog_color: signed(entry, "water_fog_color")?,
            grass_color_override: optional_signed(entry, "grass_color_override"),
            foliage_color_override: optional_signed(entry, "foliage_color_override"),
            grass_color_modifier: entry.get("grass_color_modifier").and_then(JsonValue::as_str).unwrap_or("none").to_owned(),
            temperature: float(entry, "temperature")?,
            temperature_modifier: entry.get("temperature_modifier").and_then(JsonValue::as_str).unwrap_or("none").to_owned(),
            downfall: float(entry, "downfall")?,
            has_precipitation: flag_field(entry, "has_precipitation")?,
        };
        biomes.insert(id.clone(), visual);
    }
    if biomes.is_empty() {
        return Err(FactsError::new("biome_visuals: no entries"));
    }
    Ok(biomes)
}

fn parse_map_decorations(
    section: &JsonValue,
) -> Result<(Vec<MapDecoration>, BTreeMap<String, usize>), FactsError> {
    let rows = section
        .as_array()
        .ok_or_else(|| FactsError::new("map_decorations: not an array"))?;
    if rows.is_empty() {
        return Err(FactsError::new("map_decorations: no rows"));
    }
    let mut decorations = Vec::with_capacity(rows.len());
    let mut by_id = BTreeMap::new();
    for row in rows {
        let id = string(row, "id")?.to_owned();
        let sprite = string(row, "sprite")?.to_owned();
        if sprite.is_empty() {
            return Err(FactsError::new(format!(
                "map_decorations: {id} names no sprite"
            )));
        }
        let decoration = MapDecoration {
            constant: string(row, "constant")?.to_owned(),
            id: id.clone(),
            sprite,
            map_color: signed(row, "map_color")?,
            show_on_item_frame: flag_field(row, "show_on_item_frame")?,
            track_count: flag_field(row, "track_count")?,
            exploration_map_element: row
                .get("exploration_map_element")
                .and_then(JsonValue::as_bool),
        };
        if by_id.insert(id.clone(), decorations.len()).is_some() {
            return Err(FactsError::new(format!(
                "map_decorations: {id} is registered twice"
            )));
        }
        decorations.push(decoration);
    }
    Ok((decorations, by_id))
}

fn parse_entity_types(
    section: &JsonValue,
) -> Result<BTreeMap<String, EntityTypeFacts>, FactsError> {
    let rows = section
        .as_array()
        .ok_or_else(|| FactsError::new("entity_types: not an array"))?;
    if rows.is_empty() {
        return Err(FactsError::new("entity_types: no rows"));
    }
    let mut types = BTreeMap::new();
    for row in rows {
        let id = string(row, "id")?.to_owned();
        let width = float(row, "width")?;
        let height = float(row, "height")?;
        // `createNothing` registrations (`marker`, `lightning_bolt`, the
        // display entities) are sized zero, so a negative axis is the defect,
        // not a zero one.
        if width < 0.0 || height < 0.0 {
            return Err(FactsError::new(format!(
                "entity_types: {id} has a negative size"
            )));
        }
        let facts = EntityTypeFacts {
            id: id.clone(),
            width,
            height,
            eye_height: optional_float(row, "eye_height"),
            category: string(row, "category")?.to_owned(),
            fire_immune: flag_field(row, "fire_immune")?,
            client_tracking_range: signed(row, "client_tracking_range")?,
        };
        if types.insert(id.clone(), facts).is_some() {
            return Err(FactsError::new(format!(
                "entity_types: {id} is registered twice"
            )));
        }
    }
    Ok(types)
}

fn parse_mob_variants(
    section: &JsonValue,
) -> Result<BTreeMap<String, MobVariantFamily>, FactsError> {
    let families = section
        .as_object()
        .ok_or_else(|| FactsError::new("mob_variants: not an object"))?;
    if families.is_empty() {
        return Err(FactsError::new("mob_variants: no families"));
    }
    let mut out = BTreeMap::new();
    for (family, value) in families {
        let class = string(value, "class")?.to_owned();
        let kind = string(value, "kind")?.to_owned();
        let count = number(value, "count")?;
        let rows = value
            .get("entries")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| FactsError::new(format!("mob_variants: {family} has no entries")))?;
        if rows.len() as u64 != count {
            return Err(FactsError::new(format!(
                "mob_variants: {family} count {count} disagrees with {} entries",
                rows.len()
            )));
        }
        let spawn_fallback = value
            .get("spawn_fallback")
            .and_then(JsonValue::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let mut entries = Vec::with_capacity(rows.len());
        let mut seen = std::collections::BTreeSet::new();
        for row in rows {
            let id = string(row, "id")?.to_owned();
            if !seen.insert(id.clone()) {
                return Err(FactsError::new(format!(
                    "mob_variants: {family} registers {id} twice"
                )));
            }
            let assets = row.get("assets");
            entries.push(MobVariant {
                id: id.clone(),
                constant: string(row, "constant")?.to_owned(),
                ordinal: optional_signed(row, "ordinal"),
                texture: optional_text(row, "texture"),
                plank_block: optional_text(row, "plank_block"),
                wild_texture: variant_asset(assets, "wild"),
                tame_texture: variant_asset(assets, "tame"),
                angry_texture: variant_asset(assets, "angry"),
                biomes: optional_text(row, "biomes"),
            });
        }
        out.insert(
            family.clone(),
            MobVariantFamily {
                class,
                kind,
                count: count as usize,
                spawn_fallback,
                entries,
            },
        );
    }
    Ok(out)
}

fn variant_asset(assets: Option<&JsonValue>, kind: &str) -> Option<String> {
    assets
        .and_then(|assets| assets.get(kind))
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
}

/// A process-wide cache slot for the world facts: either the validated
/// document or why it is absent.
enum WorldSlot {
    Loaded(&'static WorldFacts),
    Missing(String),
}

static ACTIVE_WORLD: OnceLock<WorldSlot> = OnceLock::new();

/// Install the world facts from one host assets directory, or return the ones
/// already installed. `assets_dir` is the directory that holds the artifact
/// (the repository `assets/`, or `<game dir>/assets`).
pub fn install_world_facts_from_assets_dir(assets_dir: &Path) -> Option<&'static WorldFacts> {
    match install_world(&[assets_dir.join(WORLD_ARTIFACT)]) {
        WorldSlot::Loaded(facts) => Some(facts),
        WorldSlot::Missing(_) => None,
    }
}

/// The process-wide world facts, loaded from the standard asset roots on first
/// use.
pub fn active_world_facts() -> Option<&'static WorldFacts> {
    match install_world(&[]) {
        WorldSlot::Loaded(facts) => Some(facts),
        WorldSlot::Missing(_) => None,
    }
}

/// Why [`active_world_facts`] has no facts, once it has been probed.
pub fn world_facts_unavailable_reason() -> Option<&'static str> {
    match ACTIVE_WORLD.get() {
        Some(WorldSlot::Missing(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

/// Peek at the world-facts slot without installing — `Some(true)` loaded,
/// `Some(false)` missing, `None` not yet probed. The load-time health
/// report reads this so an early probe can never mask an artifact a later
/// [`install_world_facts_from_assets_dir`] would have found.
pub fn world_facts_peek() -> Option<bool> {
    match ACTIVE_WORLD.get() {
        Some(WorldSlot::Loaded(_)) => Some(true),
        Some(WorldSlot::Missing(_)) => Some(false),
        None => None,
    }
}

fn install_world(extra: &[PathBuf]) -> &'static WorldSlot {
    ACTIVE_WORLD.get_or_init(|| {
        let mut candidates: Vec<PathBuf> = extra.to_vec();
        candidates.extend(world_default_candidates());
        let mut searched: Vec<String> = Vec::new();
        for candidate in candidates {
            searched.push(candidate.display().to_string());
            if !candidate.is_file() {
                continue;
            }
            return match WorldFacts::load(&candidate) {
                Ok(facts) => WorldSlot::Loaded(Box::leak(Box::new(facts))),
                Err(error) => {
                    let reason = format!("{}: {error}", candidate.display());
                    report_world(&reason);
                    WorldSlot::Missing(reason)
                }
            };
        }
        let reason = format!(
            "{WORLD_ARTIFACT_RELATIVE} not found (searched {}); biome colours, map \
             decorations, entity dimensions and mob variant names are unavailable until \
             it is generated",
            searched.join(", ")
        );
        report_world(&reason);
        WorldSlot::Missing(reason)
    })
}

fn world_default_candidates() -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from(WORLD_ARTIFACT_RELATIVE),
        PathBuf::from(format!("../{WORLD_ARTIFACT_RELATIVE}")),
    ];
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            paths.push(ancestor.join(WORLD_ARTIFACT_RELATIVE));
        }
    }
    paths
}

/// One line, once per process: a missing world artifact is a defect too.
fn report_world(reason: &str) {
    eprintln!("megu-client: vanilla world facts: {reason}");
}

#[cfg(test)]
pub(crate) mod test_fixture {
    use super::*;

    /// The two `item_use` sections, spelled the way the extractor emits them.
    ///
    /// `sentry_plain` and `sentry_fast` are the two food defaults with the
    /// artifact's own `trunc(eat_seconds * 20)` rule applied, `sentry_override`
    /// is a class that answers its own duration, and `sentry_charge` is a charge
    /// duration plus the tail. The ids are sorted, as the extractor emits them.
    /// `item_color_providers`, spelled the way the extractor emits it.
    ///
    /// Every id and default is a sentinel: a consumer that kept a hand-written
    /// item-to-colour table cannot produce `sentry_leather` at `0xFFA06540` or
    /// `sentry_grass` at `0xFF7CBD6B`, so a test that asserts them is asserting
    /// the data path. One row per provider kind keeps `kind` a closed vocabulary.
    const ITEM_COLOR_SECTION: &str = r##",
         "item_color_providers": [
           {"items": ["minecraft:sentry_leather"], "kind": "dyed", "gate": 0,
            "default": "#FFA06540", "source": "sentry: DyedItemColor.getOrDefault"},
           {"items": ["minecraft:sentry_wolf"], "kind": "wolf_armor", "gate": 1,
            "default": "#00000000", "source": "sentry: the second dyed layer"},
           {"items": ["minecraft:sentry_splash", "minecraft:sentry_potion"],
            "kind": "potion", "gate": 0, "default": "#FF385DC6",
            "source": "sentry: PotionContents empty colour"},
           {"items": ["minecraft:sentry_egg"], "kind": "spawn_egg",
            "default": "#FF7A9A2E", "highlight": "#FF5E7A26",
            "source": "sentry: SpawnEggItem background/highlight"},
           {"items": ["minecraft:sentry_star"], "kind": "firework", "gate": 1,
            "default": "#FF8A8A8A", "source": "sentry: the empty explosion colour"},
           {"items": ["minecraft:sentry_map"], "kind": "map", "gate": 0,
            "default": "#FF46402E", "source": "sentry: MapItemColor.DEFAULT"},
           {"items": ["minecraft:sentry_grass"], "kind": "block_tint",
            "default": "#FF7CBD6B", "source": "sentry: the block provider"},
           {"items": ["minecraft:sentry_fern"], "kind": "grass",
            "default": "#FF7CBD6B", "source": "sentry: GrassColor.get(0.5, 1.0)"}
         ]"##;

    const ITEM_USE_SECTIONS: &str = r#",
         "item_use": {
           "food": {"default_eat_seconds": 1.6, "fast_eat_seconds": 0.8,
                    "ticks": "trunc(eat_seconds * 20)"},
           "crossbow": {"charge_seconds": 1.25, "charge_ticks": 25,
                        "use_duration_extra_ticks": 3},
           "entries": [
             {"id": "minecraft:sentry_charge", "use_ticks": 28, "use_anim": "CROSSBOW",
              "source": "sentry: the charge duration plus the tail"},
             {"id": "minecraft:sentry_fast", "use_ticks": 16, "use_anim": "EAT",
              "source": "sentry: the fast food default"},
             {"id": "minecraft:sentry_override", "use_ticks": 40, "use_anim": "DRINK",
              "source": "sentry: the class override"},
             {"id": "minecraft:sentry_plain", "use_ticks": 32, "use_anim": "EAT",
              "source": "sentry: the plain food default"}
           ],
           "stack_dependent": [
             {"id": "minecraft:sentry_dependent", "use_anim": "TOOT_HORN",
              "source": "sentry: the stack's own component data"}
           ]
         },
         "crossbow_charge_enchantments": [
           {"enchantment": "minecraft:sentry_quick",
            "effect": "minecraft:crossbow_charge_time",
            "operation": "minecraft:add", "value_type": "minecraft:linear",
            "base": -0.25, "per_level_above_first": -0.25, "max_level": 3}
         ]"#;

    /// `block_render_types`, spelled the way the extractor emits it.
    ///
    /// Every id is a sentinel: a consumer that kept a hand-written translucent
    /// list cannot produce `sentry_glass` on the cutout pass or `sentry_ice` on
    /// the translucent one, so a test that asserts them is asserting the data
    /// path. One row per pass keeps `ChunkRenderLayer` a closed vocabulary.
    const BLOCK_RENDER_TYPES: &str = r#",
         "block_render_types": {
           "by_block": {
             "cutout": ["sentry_glass", "sentry_bars"],
             "cutout_mipped": ["sentry_mipped", "sentry_leaves"],
             "translucent": ["sentry_ice"],
             "tripwire": ["sentry_tripwire"]
           },
           "default": "solid",
           "fluid_render_types": {"sentry_water": "translucent"},
           "leaves_blocks": ["sentry_leaves"],
           "leaves_rule": {"fancy": "cutout_mipped", "fast": "solid"},
           "source": "sentry: ItemBlockRenderTypes"
         }"#;

    /// The smallest document the reader accepts, mirroring the extractor's
    /// shape.
    ///
    /// Every content value is a sentinel on purpose: a consumer that still
    /// carries a hand-written dye, tint, effect or item-use table cannot produce
    /// `sentry3`, `entity/bed/sentry3` or `sentry_plain`'s 32 ticks, so a test
    /// that asserts them is asserting the data path.
    pub(crate) fn artifact() -> String {
        let dyes: Vec<String> = (0..16)
        .map(|id| {
            format!(
                "{{\"id\":{id},\"name\":\"sentry{id}\",\"sRGB\":\"#{:06X}\",\"firework\":null,\"text\":null}}",
                0x100000 + id
            )
        })
        .collect();
        let effects: Vec<String> = (0..39)
        .map(|id| {
            format!(
                "{{\"id\":\"sentry_effect{id}\",\"sprite\":\"sentry_sprite{id}\",\"category\":\"{}\",\"rgb\":\"#{:06X}\"}}",
                if id % 3 == 0 { "BENEFICIAL" } else { "HARMFUL" },
                0x200000 + id
            )
        })
        .collect();
        let beds: Vec<String> = (0..16)
            .map(|id| format!("\"sentry{id}\":\"entity/bed/sentry{id}\""))
            .collect();
        let shulkers: Vec<String> = (0..16)
            .map(|id| format!("\"sentry{id}\":\"entity/shulker/shulker_sentry{id}\""))
            .collect();
        let wire: Vec<String> = (0..16)
            .map(|power| format!("\"#{:06X}\"", wire_colour(power)))
            .collect();
        format!(
        "{{\"format\":{SUPPORTED_FORMAT},\"minecraft\":\"{MINECRAFT}\",\
         \"jar_sha1\":\"{CLIENT_JAR_SHA1}\",\"generated_by\":\"{GENERATOR}\",\
         \"extractor_version\":{SUPPORTED_EXTRACTOR_VERSION},\
         \"derivation\":{{\"dyes\":\"bytecode\",\"mob_effects\":\"bytecode\",\
         \"dyed_entity_textures\":\"resource\",\"redstone_wire_tint\":\"bytecode\",\
         \"block_tint_providers\":\"bytecode\",\"item_use\":\"bytecode\",\
         \"crossbow_charge_enchantments\":\"resource\",\
         \"model_materials\":\"bytecode\",\"firework\":\"bytecode\",\
         \"item_color_providers\":\"bytecode: ItemColors.createDefault()\",
         \"block_render_types\":\"bytecode: ItemBlockRenderTypes\"}},\
         \"dyes\":{{\"order\":[],\"entries\":[{}]}},\
         \"mob_effects\":{{\"entries\":[{}]}},\
         \"dyed_entity_textures\":{{\"bed\":{{\"pattern\":\"entity/bed/{{dye}}\",\"by_dye\":{{{}}}}},\
         \"shulker\":{{\"pattern\":\"entity/shulker/shulker_{{dye}}\",\"by_dye\":{{{}}}}}}},\
         \"redstone_wire_tint\":{{\"rgb\":[{}]}},\
         \"model_materials\":{{\"sentry_fire_0\":{{\"atlas\":\"sentry:atlas\",\"sprite\":\"sentry/fire_0\"}}}},\
         \"firework\":{{\"shapes\":[{{\"id\":0,\"name\":\"sentry_ball\",\"spawn\":\"ball\",\"radius\":0.25,\"steps\":2}}]}},\
         \"block_tint_providers\":[\
         {{\"blocks\":[\"test_grass\",\"test_fern\"],\"kinds\":[\"grass\",\"grass_constant\"],\"constants\":[],\"tint_index_gate\":false,\"returns_missing\":false}},\
         {{\"blocks\":[\"test_lily\"],\"kinds\":[\"constant\"],\"constants\":[\"#FF71C35C\",\"#FF208030\"],\"tint_index_gate\":false,\"returns_missing\":false}},\
         {{\"blocks\":[\"test_wire\"],\"kinds\":[\"redstone_power\"],\"constants\":[],\"tint_index_gate\":false,\"returns_missing\":false}},\
         {{\"blocks\":[\"test_petals\"],\"kinds\":[\"grass\",\"tint_index_negative\"],\"constants\":[],\"tint_index_gate\":true,\"returns_missing\":true}},\
         {{\"blocks\":[\"test_stem\"],\"kinds\":[\"stem_age\"],\"constants\":[],\"tint_index_gate\":false,\"returns_missing\":false}}]{item_use_sections}{item_color_section}{block_render_types}}}",
        dyes.join(","),
        effects.join(","),
        beds.join(","),
        shulkers.join(","),
        wire.join(","),
        item_use_sections = ITEM_USE_SECTIONS,
        item_color_section = ITEM_COLOR_SECTION,
        block_render_types = BLOCK_RENDER_TYPES
    )
    }
}

#[cfg(test)]
mod tests {
    use super::test_fixture::artifact;
    use super::*;

    fn parsed() -> VisualFacts {
        VisualFacts::parse(&artifact(), Path::new("fixture.json")).expect("fixture must parse")
    }

    #[test]
    fn header_and_derivation_are_required() {
        let facts = parsed();
        assert_eq!(facts.source().format, SUPPORTED_FORMAT);
        assert_eq!(facts.source().generated_by, GENERATOR);

        let without_derivation =
            artifact().replace("\"derivation\":{\"dyes\":\"bytecode\",", "\"derivation\":{");
        assert!(VisualFacts::parse(&without_derivation, Path::new("x")).is_err());
        let wrong_format = artifact().replacen("\"format\":1", "\"format\":99", 1);
        assert!(VisualFacts::parse(&wrong_format, Path::new("x")).is_err());
        let wrong_version = artifact().replace(MINECRAFT, "1.21.0");
        assert!(VisualFacts::parse(&wrong_version, Path::new("x")).is_err());
        let no_section =
            artifact().replace("\"dyes\":{\"order\":[],", "\"dyes_unused\":{\"order\":[],");
        assert!(VisualFacts::parse(&no_section, Path::new("x")).is_err());
    }

    /// `item_color_providers` is the jar's `ItemColors.createDefault()`
    /// registration list; the fixture spells sentinel ids so only the data path
    /// can answer them.
    #[test]
    fn item_colour_registrations_read_the_artifact() {
        let facts = parsed();
        assert!(facts.item_color_providers_present());
        assert_eq!(facts.item_color_providers().len(), 8);
        assert_eq!(facts.item_colors().item_count(), 9);

        let leather = facts
            .item_color_provider("minecraft:sentry_leather")
            .expect("the dyed registration");
        assert_eq!(leather.kind, ItemColorProviderKind::Dyed);
        assert_eq!(leather.gate, Some(0));
        assert_eq!(leather.default_argb, 0xFFA0_6540);
        assert_eq!(leather.highlight_argb, None);

        let wolf = facts
            .item_color_provider("minecraft:sentry_wolf")
            .expect("the wolf armour registration");
        assert_eq!(wolf.kind, ItemColorProviderKind::WolfArmor);
        assert_eq!(wolf.gate, Some(1));
        // `DyedItemColor.getOrDefault(stack, 0)`: no dyed layer, no colour.
        assert_eq!(wolf.default_argb, 0x0000_0000);

        // One row covers several items when they share the answer.
        let splash = facts
            .item_color_provider("minecraft:sentry_splash")
            .expect("the potion registration");
        assert_eq!(splash.kind, ItemColorProviderKind::Potion);
        assert_eq!(splash.default_argb, 0xFF38_5DC6);
        assert_eq!(
            facts
                .item_color_provider("minecraft:sentry_potion")
                .map(|row| row.items.clone()),
            Some(vec![
                "minecraft:sentry_splash".to_owned(),
                "minecraft:sentry_potion".to_owned()
            ])
        );

        let egg = facts
            .item_color_provider("minecraft:sentry_egg")
            .expect("the spawn egg registration");
        assert_eq!(egg.kind, ItemColorProviderKind::SpawnEgg);
        assert_eq!(egg.gate, None, "a spawn egg owns both tint indices");
        assert_eq!(egg.default_argb, 0xFF7A_9A2E);
        assert_eq!(egg.highlight_argb, Some(0xFF5E_7A26));

        // A `BlockColors`-backed row keeps the block provider's no-world answer.
        let grass = facts
            .item_color_provider("minecraft:sentry_grass")
            .expect("the block item registration");
        assert_eq!(grass.kind, ItemColorProviderKind::BlockTint);
        assert_eq!(grass.default_argb, 0xFF7C_BD6B);

        assert!(facts.item_color_provider("minecraft:absent").is_none());
    }

    /// An artifact generated before the section existed still loads, and the gap
    /// is observable: `item_color_providers_present` is what a consumer reports.
    #[test]
    fn an_artifact_without_item_colours_reports_the_gap() {
        let text = artifact().replace(
            ",\n         \"item_color_providers\": [",
            ",\n         \"item_color_providers_unused\": [",
        );
        let facts = VisualFacts::parse(&text, Path::new("x")).expect("still readable");
        assert!(!facts.item_color_providers_present());
        assert!(facts.item_color_providers().is_empty());
        assert_eq!(facts.item_colors().item_count(), 0);
        assert!(facts.item_color_provider("minecraft:sentry_leather").is_none());
    }

    /// `block_render_types` is the jar's `ItemBlockRenderTypes`, so the sentinel
    /// passes can only come from the document.
    #[test]
    fn block_render_types_read_the_artifact() {
        let facts = parsed();
        assert!(facts.block_render_types_present());
        assert_eq!(
            facts.block_render_layer("minecraft:sentry_glass"),
            Some(ChunkRenderLayer::Cutout)
        );
        // The same answer for a registry path without its namespace.
        assert_eq!(
            facts.block_render_layer("sentry_glass"),
            Some(ChunkRenderLayer::Cutout)
        );
        assert_eq!(
            facts.block_render_layer("sentry_ice"),
            Some(ChunkRenderLayer::Translucent)
        );
        assert_eq!(
            facts.block_render_layer("sentry_tripwire"),
            Some(ChunkRenderLayer::Tripwire)
        );
        // A block in no table answers the extracted default pass, which is what
        // vanilla's `getOrDefault(block, solid)` does.
        assert_eq!(
            facts.block_render_layer("minecraft:sentry_stone"),
            Some(ChunkRenderLayer::Solid)
        );
        // The leaves rule is a class test that runs before the table.
        assert!(facts.is_leaves_block("sentry_leaves"));
        assert!(facts.is_leaves_block("minecraft:sentry_leaves"));
        assert_eq!(
            facts.block_render_layer("sentry_leaves"),
            Some(ChunkRenderLayer::CutoutMipped)
        );
        assert!(!facts.is_leaves_block("sentry_glass"));

        let table = facts.block_render_types();
        assert_eq!(table.len(), 6);
        assert_eq!(table.blocks().count(), 6);
        assert_eq!(table.default_layer(), ChunkRenderLayer::Solid);
        assert_eq!(
            table.leaves_rule(),
            (ChunkRenderLayer::CutoutMipped, ChunkRenderLayer::Solid)
        );
        assert_eq!(table.leaves_blocks().len(), 1);
        assert_eq!(
            table.fluid_layer("minecraft:sentry_water"),
            Some(ChunkRenderLayer::Translucent)
        );
        // Every pass the artifact names has a reader variant.
        for layer in [ChunkRenderLayer::Solid, ChunkRenderLayer::CutoutMipped,
                      ChunkRenderLayer::Cutout, ChunkRenderLayer::Translucent,
                      ChunkRenderLayer::Tripwire] {
            assert_eq!(ChunkRenderLayer::parse(layer.as_str()), Some(layer));
        }
        assert_eq!(ChunkRenderLayer::parse("glowing"), None);
    }

    /// An artifact generated before the section existed still loads, and the gap
    /// is observable: `block_render_types_present` is what a consumer reports.
    #[test]
    fn an_artifact_without_block_render_types_reports_the_gap() {
        let text = artifact().replace(
            r#""block_render_types": {"#,
            r#""block_render_types_unused": {"#,
        );
        assert_ne!(text, artifact(), "the fixture carries the section");
        let facts = VisualFacts::parse(&text, Path::new("x")).expect("still readable");
        assert!(!facts.block_render_types_present());
        assert!(facts.block_render_types().is_empty());
        assert!(facts.block_render_layer("sentry_glass").is_none());
        assert!(!facts.is_leaves_block("sentry_leaves"));
    }

    /// A malformed section is refused, not skipped: a silently dropped row is a
    /// block that renders through the wrong pass and looks vanilla.
    #[test]
    fn malformed_block_render_types_are_refused() {
        let cases = [
            // An unknown pass is a schema change, not a default.
            (r#""tripwire": ["sentry_tripwire"]"#, r#""glowing": ["sentry_tripwire"]"#),
            // The same block on two passes means the extractor emitted two answers.
            (r#""translucent": ["sentry_ice"]"#, r#""translucent": ["sentry_glass"]"#),
            // The leaves rule and the table are one fact; a document whose arms
            // disagree cannot be rendered consistently.
            (r#""fancy": "cutout_mipped""#, r#""fancy": "translucent""#),
            // Every field the reader needs is required.
            (r#""default": "solid","#, r#""default_unused": "solid","#),
            (r#""default": "solid""#, r#""default": "glow""#),
            (r#""leaves_blocks": ["sentry_leaves"]"#, r#""leaves_blocks": []"#),
            // The table keys on registry paths, not namespaced ids.
            (r#""translucent": ["sentry_ice"]"#, r#""translucent": ["minecraft:sentry_ice"]"#),
            // The section is provenance-checked like the rest of the document.
            (
                r#""block_render_types":"bytecode: ItemBlockRenderTypes""#,
                r#""block_render_types_unused":"bytecode""#,
            ),
        ];
        for (from, to) in cases {
            let text = artifact().replace(from, to);
            assert_ne!(text, artifact(), "{from} is not in the fixture");
            assert!(
                VisualFacts::parse(&text, Path::new("x")).is_err(),
                "a malformed block_render_types section must be refused: {from} -> {to}"
            );
        }
    }

    /// The generated artifact is a local output, so a checkout without it prints
    /// why the artifact-driven assertion skips instead of passing it silently.
    fn generated_artifact() -> Option<String> {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../assets/")).join(ARTIFACT);
        match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skip: {} is not generated", path.display());
                None
            }
            Err(error) => panic!("cannot read {}: {error}", path.display()),
        }
    }

    /// The 1.21.1 `ItemBlockRenderTypes`, block by block: the passes the old
    /// `*_leaves` and `contains("glass")` heuristics could not answer.
    #[test]
    fn block_render_types_artifact_carries_the_vanilla_passes() {
        let Some(text) = generated_artifact() else {
            return;
        };
        let facts =
            VisualFacts::parse(&text, Path::new(ARTIFACT)).expect("the generated facts must parse");
        assert!(facts.block_render_types_present());
        for (block, pass) in [
            ("stone", ChunkRenderLayer::Solid),
            ("grass_block", ChunkRenderLayer::CutoutMipped),
            ("oak_leaves", ChunkRenderLayer::CutoutMipped),
            // `TYPE_BY_BLOCK` lists these under `cutoutMipped`; the old
            // leaves-only rule missed every one of them.
            ("iron_bars", ChunkRenderLayer::CutoutMipped),
            ("glass_pane", ChunkRenderLayer::CutoutMipped),
            ("hopper", ChunkRenderLayer::CutoutMipped),
            ("glass", ChunkRenderLayer::Cutout),
            ("oak_sapling", ChunkRenderLayer::Cutout),
            ("lily_pad", ChunkRenderLayer::Cutout),
            ("vine", ChunkRenderLayer::Cutout),
            ("ice", ChunkRenderLayer::Translucent),
            ("slime_block", ChunkRenderLayer::Translucent),
            ("honey_block", ChunkRenderLayer::Translucent),
            ("white_stained_glass", ChunkRenderLayer::Translucent),
            ("tinted_glass", ChunkRenderLayer::Translucent),
            ("nether_portal", ChunkRenderLayer::Translucent),
            ("bubble_column", ChunkRenderLayer::Translucent),
            ("tripwire", ChunkRenderLayer::Tripwire),
        ] {
            assert_eq!(facts.block_render_layer(block), Some(pass), "{block}");
            assert_eq!(
                facts.block_render_layer(&format!("minecraft:{block}")),
                Some(pass),
                "minecraft:{block}"
            );
        }
        assert_eq!(facts.block_render_types().default_layer(), ChunkRenderLayer::Solid);
        assert_eq!(
            facts.block_render_types().fluid_layer("water"),
            Some(ChunkRenderLayer::Translucent)
        );
        assert_eq!(
            facts.block_render_types().leaves_rule(),
            (ChunkRenderLayer::CutoutMipped, ChunkRenderLayer::Solid)
        );
        // The LeavesBlock family is a class fact, so it is not the `*_leaves`
        // name shape: `azalea_leaves` and `mangrove_leaves` are members, and
        // `potted_azalea_bush` is not.
        let leaves = facts.block_render_types().leaves_blocks();
        assert_eq!(leaves.len(), 10);
        for leaf in ["azalea_leaves", "cherry_leaves", "mangrove_leaves", "oak_leaves"] {
            assert!(facts.is_leaves_block(leaf), "{leaf}");
        }
        assert!(!facts.is_leaves_block("potted_azalea_bush"));
        // 252 cutout + 17 cutout_mipped + 39 translucent + 1 tripwire.
        assert_eq!(facts.block_render_types().len(), 309);
    }

    /// A malformed row is refused, not skipped: a silently dropped registration
    /// is an item that renders untinted and looks vanilla.
    #[test]
    fn malformed_item_colour_rows_are_refused() {
        let cases = [
            // An unknown provider kind is a schema change, not a default.
            ("\"kind\": \"dyed\"", "\"kind\": \"not_a_provider\""),
            // Colours are `#AARRGGBB`; a short or non-hex colour is a bug upstream.
            ("\"default\": \"#FFA06540\"", "\"default\": \"#A06540\""),
            ("\"default\": \"#FF385DC6\"", "\"default\": \"#zzzzzzzz\""),
            // The same item twice means the extractor emitted two answers for it.
            (
                "\"minecraft:sentry_wolf\"",
                "\"minecraft:sentry_leather\"",
            ),
            // Every row has to name the bytecode it came from.
            (
                "\"source\": \"sentry: MapItemColor.DEFAULT\"",
                "\"provenance\": \"sentry: MapItemColor.DEFAULT\"",
            ),
        ];
        for (from, to) in cases {
            let text = artifact().replace(from, to);
            assert_ne!(text, artifact(), "{from} is not in the fixture");
            assert!(
                VisualFacts::parse(&text, Path::new("x")).is_err(),
                "a malformed item colour row must be refused: {from} -> {to}"
            );
        }
        // The section is provenance-checked like the rest of the document.
        let undeclared = artifact().replace(
            "\"item_color_providers\":\"bytecode: ItemColors.createDefault()\"",
            "\"item_color_providers_unused\":\"bytecode\"",
        );
        assert_ne!(undeclared, artifact());
        assert!(VisualFacts::parse(&undeclared, Path::new("x")).is_err());
    }

    #[test]
    fn wire_colours_are_validated_against_the_jar_formula() {
        let facts = parsed();
        assert_eq!(facts.wire_color(0), Some(0x4C0000));
        assert_eq!(facts.wire_color(15), Some(0xFF3200));
        // A hand edit is refused instead of rendered.
        let edited = artifact().replace("\"#4C0000\"", "\"#4C0001\"");
        assert!(VisualFacts::parse(&edited, Path::new("x")).is_err());
    }

    #[test]
    fn dye_and_effect_queries_read_the_artifact() {
        let facts = parsed();
        assert_eq!(facts.dye_ordinal("sentry3"), Some(3));
        assert_eq!(facts.dye_name(14), Some("sentry14"));
        assert_eq!(facts.dye_srgb("sentry14"), Some(0x10000E));
        assert_eq!(
            facts.dyed_entity_texture("bed", "sentry14"),
            Some("entity/bed/sentry14")
        );
        assert_eq!(facts.dyed_entity_textures("shulker").len(), 16);
        assert_eq!(facts.effect_name(0), Some("sentry_effect0"));
        assert_eq!(facts.effect_sprite(1), Some("sentry_sprite1"));
        assert_eq!(facts.effect_is_beneficial(0), Some(true));
        assert_eq!(facts.effect_is_beneficial(1), Some(false));
        assert_eq!(facts.effect_name(39), None);
        assert_eq!(facts.effect_ordinal("sentry_effect5"), Some(5));
        assert_eq!(facts.effect_sprites().count(), 39);
    }

    #[test]
    fn model_materials_read_the_artifact() {
        let facts = parsed();
        let material = facts.model_material("sentry_fire_0").expect("sentinel material");
        assert_eq!(material.atlas, "sentry:atlas");
        assert_eq!(material.sprite, "sentry/fire_0");
        assert_eq!(facts.model_material("fire_0"), None);
        assert_eq!(facts.model_materials().count(), 1);
        // The section is required, not optional: a document whose materials
        // carry no sprite is a different artifact, not one whose entity passes
        // fall back to a table.
        let stripped = artifact().replace(
            "\"sprite\":\"sentry/fire_0\"",
            "\"sprite_unused\":\"sentry/fire_0\"",
        );
        assert!(VisualFacts::parse(&stripped, Path::new("x")).is_err());
    }

    #[test]
    fn firework_shapes_read_the_artifact() {
        let facts = parsed();
        let shape = facts.firework().shape(0).expect("sentinel shape");
        assert_eq!(shape.name, "sentry_ball");
        assert_eq!(
            shape.spawn,
            FireworkShapeSpawn::Ball {
                radius: 0.25,
                steps: 2,
            }
        );
        assert_eq!(facts.firework().len(), 1);
        // The section is required too: a document whose derivation does not
        // name `firework` is a different artifact, not one whose explosions
        // fall back to a hand-written shape table.
        let unnamed = artifact().replace(",\"firework\":\"bytecode\"", "");
        assert_ne!(unnamed, artifact(), "the fixture names no firework derivation");
        assert!(VisualFacts::parse(&unnamed, Path::new("x")).is_err());
    }

    #[test]
    fn tint_sources_follow_the_provider_kinds() {
        let facts = parsed();
        assert_eq!(
            facts.tint_source("test_fern"),
            Some(TintSource::Biome(BiomeTint::Grass))
        );
        // The multi-constant registration answers with its in-world branch.
        assert_eq!(
            facts.tint_source("test_lily"),
            Some(TintSource::Constant(0x208030))
        );
        assert_eq!(
            facts.tint_source("test_wire"),
            Some(TintSource::RedstonePower)
        );
        assert_eq!(
            facts.tint_source("test_petals"),
            Some(TintSource::Biome(BiomeTint::Grass))
        );
        assert_eq!(
            facts.tint_source("test_stem"),
            Some(TintSource::StemAge)
        );
        assert_eq!(facts.tint_source("stone"), None);
        let petals = facts.tint_provider("test_petals").expect("registered");
        assert!(petals.tint_index_gated && petals.returns_missing);
    }

    /// The stem gradient is the vanilla formula, so its endpoint has to land on
    /// the constant the jar registers for the attached stems: age `7` is
    /// `0xE0C71C`, the same colour `attached_pumpkin_stem` returns outright.
    #[test]
    fn stem_age_tint_is_the_vanilla_gradient() {
        assert_eq!(stem_age_tint(0), 0x00_ff00);
        assert_eq!(stem_age_tint(3), 0x60_e70c);
        assert_eq!(stem_age_tint(7), 0xe0_c71c);
        // `StemBlock.AGE` is `0..=7`, so the clamp is the property's own range
        // rather than a policy choice.
        assert_eq!(stem_age_tint(u8::MAX), stem_age_tint(7));
    }

    #[test]
    fn a_present_but_broken_artifact_fails_closed() {
        assert!(VisualFacts::parse("{}", Path::new("x")).is_err());
        assert!(VisualFacts::parse("not json", Path::new("x")).is_err());
        // Both header pins are the item-use lane's fail-closed check: another
        // jar's classes or another generator epoch answer different numbers.
        let other_jar = artifact().replace(CLIENT_JAR_SHA1, "0".repeat(40).as_str());
        assert!(VisualFacts::parse(&other_jar, Path::new("x")).is_err());
        let other_epoch = artifact().replacen(
            &format!("\"extractor_version\":{SUPPORTED_EXTRACTOR_VERSION}"),
            "\"extractor_version\":1",
            1,
        );
        assert!(VisualFacts::parse(&other_epoch, Path::new("x")).is_err());
    }

    #[test]
    fn item_use_rows_apply_the_food_rule_and_the_class_overrides() {
        let facts = parsed();
        let item_use = facts.item_use();
        let food = item_use.food();
        // The tick counts are the artifact's rule applied to the artifact's
        // two defaults: `trunc(1.6 * 20)` and `trunc(0.8 * 20)`.
        assert_eq!(food.ticks(false), 32);
        assert_eq!(food.ticks(true), 16);
        assert_eq!(food.ticks_rule, "trunc(eat_seconds * 20)");
        assert_eq!(
            item_use.use_duration_ticks("minecraft:sentry_plain"),
            Some(32.0)
        );
        assert_eq!(
            item_use.use_duration_ticks("minecraft:sentry_fast"),
            Some(16.0)
        );
        assert_eq!(
            item_use.use_duration_ticks("minecraft:sentry_fast"),
            Some(food.ticks(true) as f32)
        );
        // A class override is not the food rule: this one's food would give 32.
        assert_eq!(
            item_use.use_duration_ticks("minecraft:sentry_override"),
            Some(40.0)
        );
        assert_ne!(
            item_use.use_duration_ticks("minecraft:sentry_override"),
            Some(food.ticks(false) as f32)
        );
        assert_eq!(
            item_use.use_anim("minecraft:sentry_override"),
            UseAnim::Drink
        );
        assert_eq!(item_use.use_anim("minecraft:sentry_plain"), UseAnim::Eat);
        // Every row keeps the derivation that produced it.
        let row = item_use.get("minecraft:sentry_plain").expect("row");
        assert!(!row.source.is_empty());
        // An item with no duration is absent, and an unresolved one is not 0.
        assert_eq!(item_use.use_duration_ticks("minecraft:sentry_absent"), None);
        assert_eq!(item_use.use_anim("minecraft:sentry_absent"), UseAnim::None);
        // The stack-dependent ids are named rather than given an invented value.
        assert_eq!(
            item_use.stack_dependent(),
            ["minecraft:sentry_dependent".to_owned()]
        );
        assert!(item_use.is_stack_dependent("minecraft:sentry_dependent"));
        assert_eq!(
            item_use.use_duration_ticks("minecraft:sentry_dependent"),
            None
        );
        assert_eq!(item_use.len(), 4);
    }

    #[test]
    fn crossbow_curve_comes_from_the_enchantment_row() {
        let facts = parsed();
        let item_use = facts.item_use();
        assert_eq!(item_use.crossbow_charge_seconds(), 1.25);
        assert_eq!(item_use.crossbow_charge_ticks(), 25.0);
        assert_eq!(item_use.crossbow_use_extra_ticks(), 3.0);
        // `CrossbowItem.getUseDuration` is the charge duration plus the tail.
        assert_eq!(
            item_use.use_duration_ticks("minecraft:sentry_charge"),
            Some(item_use.crossbow_charge_ticks() + item_use.crossbow_use_extra_ticks())
        );
        // `floor((1.25 - 0.25 * level) * 20)`, clamped at the effect's max level.
        assert_eq!(item_use.crossbow_charge_ticks_for(0), 25.0);
        assert_eq!(item_use.crossbow_charge_ticks_for(1), 20.0);
        assert_eq!(item_use.crossbow_charge_ticks_for(2), 15.0);
        assert_eq!(item_use.crossbow_charge_ticks_for(3), 10.0);
        assert_eq!(item_use.crossbow_charge_ticks_for(9), 10.0);
        assert_eq!(item_use.charge_time_reductions().len(), 1);
        assert_eq!(
            item_use.charge_time_reductions()[0].enchantment,
            "minecraft:sentry_quick"
        );
    }

    #[test]
    fn item_use_section_is_validated_not_absorbed() {
        let cases = [
            // A hand-edited tick count: vanilla's default is 0, so a row is
            // positive or it is not a row.
            (r#""use_ticks": 32"#, r#""use_ticks": 0"#),
            // An animation this client does not model.
            (r#""use_anim": "EAT""#, r#""use_anim": "CHEW""#),
            // A row that lost its derivation.
            (
                "\"source\": \"sentry: the class override\"",
                "\"source\": \"\"",
            ),
            // Rows out of order: one item would silently win.
            (
                r#""id": "minecraft:sentry_plain""#,
                r#""id": "minecraft:sentry_aaa""#,
            ),
            // An item listed as both resolved and stack-dependent.
            (
                r#""id": "minecraft:sentry_dependent", "use_anim": "TOOT_HORN""#,
                r#""id": "minecraft:sentry_plain", "use_anim": "TOOT_HORN""#,
            ),
            // The two food defaults collapsed into one.
            (r#""fast_eat_seconds": 0.8"#, r#""fast_eat_seconds": 1.6"#),
            // A charge-time effect this client cannot reproduce.
            (
                r#""operation": "minecraft:add""#,
                r#""operation": "minecraft:multiply""#,
            ),
        ];
        for (needle, replacement) in cases {
            let tampered = artifact().replacen(needle, replacement, 1);
            assert_ne!(tampered, artifact(), "the fixture has no {needle}");
            assert!(
                VisualFacts::parse(&tampered, Path::new("x")).is_err(),
                "{needle} -> {replacement} must be refused"
            );
        }
        // Without the section the derivation check fires first.
        let missing = artifact().replace(r#""item_use": {"#, r#""item_use_unused": {"#);
        assert!(VisualFacts::parse(&missing, Path::new("x")).is_err());
    }

    // -----------------------------------------------------------------------
    // assets/vanilla_world_facts_1211.json
    // -----------------------------------------------------------------------

    /// The world-facts artifact is a local generator output (`assets/**` is
    /// gitignored), so a checkout without it prints why the artifact-driven
    /// assertions skip instead of passing them silently.
    fn world_artifact() -> Option<String> {
        let path =
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../assets/")).join(WORLD_ARTIFACT);
        match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("skip: {} is not generated", path.display());
                None
            }
            Err(error) => panic!("cannot read {}: {error}", path.display()),
        }
    }

    /// The smallest world-facts document the reader accepts, mirroring
    /// `tools/vanilla_world_facts.py`'s shape.
    ///
    /// Every content value is a sentinel: a reader that still carries a
    /// hand-written biome, decoration or entity table cannot answer
    /// `sentry:biome`, `sentry:decoration` or `sentry:entity`, so a test that
    /// asserts them is asserting the data path.
    fn world_facts_document() -> String {
        format!(
            r#"{{"format":{SUPPORTED_FORMAT},"minecraft":"{MINECRAFT}",
            "jar_sha1":"{CLIENT_JAR_SHA1}","generated_by":"{WORLD_GENERATOR}",
            "extractor_version":{SUPPORTED_WORLD_EXTRACTOR_VERSION},
            "derivation":{{"biome_visuals":"resource","map_decorations":"bytecode",
            "entity_types":"bytecode","mob_variants":"bytecode"}},
            "biome_visuals":{{"count":1,"entries":{{"sentry:biome":{{"sky_color":1,
            "fog_color":2,"water_color":3,"water_fog_color":4,"grass_color_override":5,
            "foliage_color_override":null,"grass_color_modifier":"sentry_modifier",
            "temperature":0.25,"downfall":0.5,"has_precipitation":true}}}}}},
            "map_decorations":[{{"constant":"SENTRY","id":"sentry:decoration",
            "sprite":"sentry_sprite","map_color":-1,"show_on_item_frame":true,
            "track_count":false}}],
            "entity_types":[{{"id":"sentry:entity","width":0.75,"height":1.25,
            "eye_height":1.0,"category":"SENTRY","fire_immune":true,
            "client_tracking_range":12}}],
            "mob_variants":{{"sentry":{{"class":"sentry.Class","kind":"enum","count":2,
            "entries":[{{"id":"sentry:first","constant":"FIRST","ordinal":0}},
            {{"id":"sentry:second","constant":"SECOND","ordinal":1}}]}}}}}}"#
        )
    }

    #[test]
    fn world_facts_fixture_reads_every_section() {
        let facts = WorldFacts::parse(&world_facts_document(), Path::new("fixture.json"))
            .expect("the fixture must parse");
        assert_eq!(facts.biome_visual_count(), 1);
        let biome = facts.biome_visuals("sentry:biome").expect("sentinel biome");
        assert_eq!(
            (
                biome.sky_color,
                biome.fog_color,
                biome.water_color,
                biome.water_fog_color
            ),
            (1, 2, 3, 4)
        );
        assert_eq!(biome.grass_color_override, Some(5));
        assert_eq!(biome.foliage_color_override, None);
        assert_eq!(biome.grass_color_modifier, "sentry_modifier");
        assert_eq!((biome.temperature, biome.downfall), (0.25, 0.5));
        assert!(biome.has_precipitation);

        let decoration = facts.map_decoration(0).expect("sentinel decoration");
        assert_eq!(decoration.constant, "SENTRY");
        assert_eq!(decoration.sprite, "sentry_sprite");
        assert_eq!(decoration.map_color, -1);
        assert!(decoration.show_on_item_frame);
        assert!(!decoration.track_count);
        assert_eq!(
            facts.map_decoration_by_id("sentry:decoration").map(|row| row.id.as_str()),
            Some("sentry:decoration")
        );
        assert!(facts.map_decoration(1).is_none());

        let entity = facts.entity_type("sentry:entity").expect("sentinel entity");
        assert_eq!((entity.width, entity.height), (0.75, 1.25));
        assert_eq!(entity.eye_height, Some(1.0));
        assert_eq!(entity.category, "SENTRY");
        assert!(entity.fire_immune);
        assert_eq!(entity.client_tracking_range, 12);

        assert_eq!(
            facts.mob_variant_names("sentry"),
            Some(vec!["sentry:first", "sentry:second"])
        );
        let family = facts.mob_variant_family("sentry").expect("sentinel family");
        assert_eq!(family.count, 2);
        assert_eq!(family.kind, "enum");
        assert_eq!(family.class, "sentry.Class");
        assert_eq!(
            facts
                .mob_variant("sentry", "sentry:second")
                .and_then(|variant| variant.ordinal),
            Some(1)
        );
        assert!(facts.mob_variant_names("absent").is_none());
    }

    #[test]
    fn world_facts_artifact_rejects_drifted_jar_sha1() {
        // The fixture pins the check without the generated file beside it.
        let drifted_fixture = world_facts_document().replace(CLIENT_JAR_SHA1, &"0".repeat(40));
        let error = WorldFacts::parse(&drifted_fixture, Path::new("x"))
            .expect_err("another jar's document must be refused");
        assert!(
            format!("{error}").contains(CLIENT_JAR_SHA1),
            "the refusal names the pinned jar: {error}"
        );
        // The real artifact carries the same header, so drifting it there is
        // refused for the same reason.
        if let Some(text) = world_artifact() {
            let drifted = text.replace(CLIENT_JAR_SHA1, &"0".repeat(40));
            assert_ne!(drifted, text, "the artifact names the pinned jar");
            assert!(
                WorldFacts::parse(&drifted, Path::new("x")).is_err(),
                "a drifted artifact is refused"
            );
        }
    }

    #[test]
    fn world_facts_sections_are_validated_not_absorbed() {
        let cases = [
            // Another format, version or generator epoch.
            (r#""format":1"#, r#""format":99"#),
            (MINECRAFT, "1.21.0"),
            (WORLD_GENERATOR, "tools/other.py"),
            (r#""extractor_version":6"#, r#""extractor_version":99"#),
            // A section that lost its derivation tier.
            (r#""biome_visuals":"resource""#, r#""biome_visuals":"""#),
            // A section that is no longer present.
            (r#""biome_visuals":{"count""#, r#""biome_visuals_unused":{"count""#),
            // A biome table whose count disagrees with its rows.
            (r#""count":1,"entries""#, r#""count":2,"entries""#),
            // An entity row with a negative axis.
            (r#""width":0.75"#, r#""width":-0.25"#),
            // A family whose count disagrees with its rows.
            (r#""kind":"enum","count":2"#, r#""kind":"enum","count":3"#),
            // Two rows claiming one registry id.
            (r#""id":"sentry:second""#, r#""id":"sentry:first""#),
        ];
        for (needle, replacement) in cases {
            let tampered = world_facts_document().replacen(needle, replacement, 1);
            assert_ne!(
                tampered,
                world_facts_document(),
                "the fixture has no {needle}"
            );
            assert!(
                WorldFacts::parse(&tampered, Path::new("x")).is_err(),
                "{needle} -> {replacement} must be refused"
            );
        }
        assert!(WorldFacts::parse("{}", Path::new("x")).is_err());
        assert!(WorldFacts::parse("not json", Path::new("x")).is_err());
    }

    #[test]
    fn world_facts_artifact_parses_the_1211_sections() {
        let Some(text) = world_artifact() else {
            return;
        };
        let facts = WorldFacts::parse(&text, Path::new("vanilla_world_facts_1211.json"))
            .expect("the generated world facts must parse");
        let source = facts.source();
        assert_eq!(source.format, SUPPORTED_FORMAT);
        assert_eq!(source.minecraft, MINECRAFT);
        assert_eq!(source.generated_by, WORLD_GENERATOR);
        assert_eq!(source.jar_sha1, CLIENT_JAR_SHA1);
        assert_eq!(source.extractor_version, SUPPORTED_WORLD_EXTRACTOR_VERSION);

        // Every 1.21.1 biome, with plains' own effects numbers.
        assert_eq!(facts.biome_visual_count(), 64);
        let plains = facts.biome_visuals("minecraft:plains").expect("plains");
        assert_eq!(plains.sky_color, 7907327);
        assert_eq!(plains.fog_color, 12638463);
        assert_eq!(plains.water_color, 4159204);
        assert_eq!(plains.grass_color_modifier, "none");
        assert_eq!((plains.temperature, plains.downfall), (0.8, 0.4));
        assert!(plains.has_precipitation);
        assert!(facts.biome_visuals("minecraft:not_a_biome").is_none());
        assert_eq!(facts.biomes().count(), 64);

        // Declaration order starts at PLAYER, one of the untracked sprites.
        let player = facts.map_decoration(0).expect("player");
        assert_eq!(player.constant, "PLAYER");
        assert_eq!(player.id, "minecraft:player");
        assert_eq!(player.sprite, "player");
        assert_eq!(player.map_color, -1);
        assert!(player.track_count);
        assert!(!player.show_on_item_frame);
        assert_eq!(
            facts.map_decoration_by_id("minecraft:frame").map(|row| row.show_on_item_frame),
            Some(true)
        );
        assert!(facts.map_decoration_by_id("minecraft:absent").is_none());
        assert_eq!(facts.map_decorations().len(), 35);

        // The allay is the first `EntityType.Builder` registration.
        let allay = facts.entity_type("minecraft:allay").expect("allay");
        assert_eq!((allay.width, allay.height), (0.35, 0.6));
        assert_eq!(allay.eye_height, Some(0.36));
        assert_eq!(allay.category, "CREATURE");
        assert!(!allay.fire_immune);
        assert_eq!(allay.client_tracking_range, 8);
        assert!(facts.entity_type_count() > 100);

        // Mob variant families keep declaration order.
        let cats = facts.mob_variant_names("cat").expect("cat variants");
        assert_eq!(cats.len(), 11);
        assert_eq!(cats[0], "minecraft:tabby");
        assert_eq!(
            facts.mob_variant("cat", "minecraft:tabby").and_then(|row| row.texture.as_deref()),
            Some("entity/cat/tabby")
        );
        let wolves = facts.mob_variant_names("wolf").expect("wolf variants");
        assert_eq!(wolves.len(), 9);
        assert_eq!(
            facts.mob_variant("wolf", "minecraft:pale").and_then(|row| row.wild_texture.as_deref()),
            Some("minecraft:entity/wolf/wolf")
        );
        assert_eq!(
            facts.mob_variant_family("wolf").map(|family| family.spawn_fallback.clone()),
            Some(vec!["minecraft:pale".to_owned()])
        );
        assert!(facts.mob_variant_names("absent").is_none());
    }
}
