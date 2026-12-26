// SPDX-License-Identifier: LGPL-3.0-or-later
//! Runtime entity appearance resolver backed by one uploadable texture atlas.
//!
//! The public [`VanillaEntityTextureAtlas`] loader is intentionally reused as
//! the construction boundary: this module encodes the base atlas textures plus
//! the extended official entity catalog into a bounded in-memory archive, then
//! tracks the finer-grained UV rectangles inside the resulting GPU-ready
//! atlas. No Mojang asset bytes are stored in this crate.

use std::collections::{BTreeMap, BTreeSet};

use megu_client::visual_facts;
use megu_client_mesh::entity_rig::{
    classify_entity_rig, ARMOR_INFLATE_INNER, ARMOR_INFLATE_OUTER, ARMOR_SLOT_CHEST,
    ARMOR_SLOT_FEET, ARMOR_SLOT_HEAD, ARMOR_SLOT_LEGS,
};
use megu_core::dye_and_items::{equip_slot, EquipSlot};
use megu_core::hash::crc32_ieee;

use crate::player_skins::{normalize_skin_to_64x64, ResolvedPlayerSkin};
use crate::vanilla_atlas_extras::{recolor_armor_trim, VanillaAtlasExtras};
use crate::vanilla_jar::{
    ber_palette_names, ber_texture_path_for_name, entity_texture_path_for_id,
    load_vanilla_entity_atlas_from_jar_bytes, VanillaEntityTextureAtlas, MAX_MOB_VARIANT_WIRE_ID,
};
use crate::vanilla_official_extras::{default_skin_for_uuid, VanillaOfficialExtras};
use crate::world_facts;

const TEXTURE_PREFIX: &str = "assets/minecraft/textures/";
const COMPOSITE_NOMINAL_WIDTH: u32 = 1024;
const COMPOSITE_MAX_ENTRY_BYTES: usize = 7 * 1024 * 1024;
const COMPOSITE_TARGETS: &[usize] = &[1_000_000, 650_000, 400_000, 220_000];
const MAX_DYNAMIC_PLAYER_SKINS: usize = 256;
const MAX_CAPE_PIXELS: usize = 128 * 64;

const SKIN_NAMES: [&str; 9] = [
    "alex", "ari", "efe", "kai", "makena", "noor", "steve", "sunny", "zuri",
];
const WOODS: [&str; 11] = [
    "oak", "spruce", "birch", "jungle", "acacia", "dark_oak", "mangrove", "cherry", "bamboo",
    "crimson", "warped",
];

/// Visual overlay category consumed by the 3D entity rig renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntityOverlayKind {
    ArmorLayer1,
    ArmorLayer2,
    /// `HumanoidArmorLayer.renderTrim` (`gol.a(jm,…)` offsets 0-74) over the
    /// **head** armor model: the trimmed piece's own pattern sprite, painted
    /// after its armor sheet on the same slot-filtered model.
    ///
    /// Vanilla walks `CHEST, LEGS, FEET, HEAD` and re-renders
    /// `getArmorModel(slot)` per piece, so two trim patterns on one wearer
    /// never share a model: a `coast` diamond helmet and a `sentry` gold
    /// chestplate are two draws, each over its own slot's shells. The kind is
    /// per slot for exactly that reason — a layer-1-wide kind would let the
    /// helmet's pattern sprite paint the chestplate's shells.
    ArmorTrimHead,
    /// [`Self::ArmorTrimHead`] over the chest model (torso + arms).
    ArmorTrimChest,
    /// [`Self::ArmorTrimHead`] over the **layer-2** leggings model.
    ArmorTrimLegs,
    /// [`Self::ArmorTrimHead`] over the boots model.
    ArmorTrimFeet,
    SheepWool,
    CreeperCharge,
    EmissiveEyes,
    VillagerBiome,
    VillagerProfession,
    VillagerLevel,
    WolfCollar,
    CatCollar,
    HorseMarking,
    HorseArmor,
    Cape,
    /// `TropicalFishPatternLayer` (`gpf`): the pattern sheet `cge.b` selects,
    /// tinted by the pattern `DyeColor` (`cge.t`).
    TropicalFishPattern,
}

/// One additional render layer over an entity base texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityOverlayLayer {
    pub uv: [f32; 4],
    pub tint: [f32; 3],
    pub emissive: bool,
    pub inflated: f32,
    pub kind: EntityOverlayKind,
}

/// Resolved base texture and overlay stack for one entity frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityVisualLayers {
    pub base_uv: Option<[f32; 4]>,
    /// Multiply tint for the base sheet, separate from the hurt-flash tint the
    /// draw loop already carries. `TropicalFishRenderer` (`gna.a`) calls
    /// `model.setColor(variant.body_dye().d())` before `super.render`, so the
    /// whole fish model is dyed — overlays keep their own tints.
    pub base_tint: Option<[f32; 3]>,
    pub overlays: Vec<EntityOverlayLayer>,
    pub slim_arms: bool,
    /// At least one worn armor piece reports `ItemStack.hasFoil()`.
    ///
    /// Vanilla draws that as `HumanoidArmorLayer`'s `ARMOR_ENTITY_GLINT` pass:
    /// additive, lightmap-free, scrolling `misc/enchanted_glint_entity.png`
    /// (`gfh.<clinit>` offsets 447-526, field `bt`). The texture is fully
    /// opaque, so it cannot reuse the lit alpha-blended entity stream without
    /// hiding the armor it decorates; the additive owner is
    /// [`crate::entity_overlay_pass`], which paints the armor-shell quads of
    /// the rig on the `ArmorGlint` lane
    /// ([`crate::entity_overlay_pass::armor_glint_requested`]) and depth-tests
    /// them `EQUAL` the way the vanilla render type does.
    pub armor_glint: bool,
}

/// One worn armor item, resolved to the facts `HumanoidArmorLayer.render`
/// reads.
///
/// Vanilla never re-parses an item id in the armor pass: it reads
/// `Equippable.assetId` for the layer texture stem, `ArmorMaterial.Layer.dyed`
/// for the dyeable overlay, `minecraft:dyed_color` (default `-6265536`) for the
/// tint, and `ItemStack.hasFoil()` for the glint pass. This struct is that
/// fact set — the owner of the translation is the seam that holds the decoded
/// `ItemStackComponents`, not the atlas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EquipmentItem {
    /// Registry id of the worn stack, e.g. `minecraft:diamond_chestplate`.
    pub item_name: String,
    /// Decoded `minecraft:dyed_color` as linear `0.0..=1.0`, `None` when the
    /// stack carries no dye component.
    pub tint: Option<[f32; 3]>,
    /// `ItemStack.hasFoil()` — the armor glint pass.
    pub glint: bool,
}

impl EquipmentItem {
    /// An undyed, non-glinting piece.
    pub fn new(item_name: impl Into<String>) -> Self {
        Self {
            item_name: item_name.into(),
            tint: None,
            glint: false,
        }
    }

    /// An undyed piece that carries the glint.
    pub fn glinted(item_name: impl Into<String>) -> Self {
        Self {
            glint: true,
            ..Self::new(item_name)
        }
    }
}

/// Vanilla's default tint for a dyed armor layer whose stack has no
/// `minecraft:dyed_color` component: `HumanoidArmorLayer` calls
/// `DyedItemColor.getOrDefault(stack, -6265536)`.
pub const VANILLA_DYED_ARMOR_DEFAULT_TINT: [f32; 3] = [160.0 / 255.0, 101.0 / 255.0, 64.0 / 255.0];

/// The `minecraft:trim` component's two `Holder`s, as the wire carries them.
///
/// Vanilla `ArmorTrim` is `(Holder<TrimMaterial>, Holder<TrimPattern>)`, and a
/// synced holder is a `VarInt` registry id. The ids stay unresolved here for
/// the same reason `PaintingVariant` ids do: the *names* are the synced
/// registry's ordering, which [`RuntimeEntityAppearanceAtlas`] owns through the
/// jar's `trim_material/` and `trim_pattern/` datapack entries. Re-parsing an
/// item id or a pattern name at the transport seam would be a second, drifting
/// ordering.
///
/// Debt: an **inline** holder (registry id `0` plus the full definition) is not
/// decoded. `TrimMaterial`'s inline payload ends in a `Component` description
/// this crate has no NBT walker for, and mis-skipping it would desync the
/// pattern holder behind it, so such a piece renders its armor and no trim —
/// the observable soft skip rather than a guessed sprite.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArmorTrim {
    /// `minecraft:trim_material` registry id of the trim material.
    pub material: i32,
    /// `minecraft:trim_pattern` registry id of the trim pattern.
    pub pattern: i32,
}

/// The worn `minecraft:trim` facts per armor wire slot.
///
/// `HumanoidArmorLayer.renderTrim` runs per *piece*, so the four slots are
/// independent: a wearer may carry four different pattern × material pairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityArmorTrims {
    pub head: Option<ArmorTrim>,
    pub chest: Option<ArmorTrim>,
    pub legs: Option<ArmorTrim>,
    pub feet: Option<ArmorTrim>,
}

impl EntityArmorTrims {
    /// `true` when no worn piece carries a trim.
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.chest.is_none() && self.legs.is_none() && self.feet.is_none()
    }
}

/// Vanilla equipment slots relevant to armor-layer rendering, in the armor
/// pass order `CHEST, LEGS, FEET, HEAD` that `HumanoidArmorLayer` walks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityEquipmentSlots {
    pub head: Option<EquipmentItem>,
    pub chest: Option<EquipmentItem>,
    pub legs: Option<EquipmentItem>,
    pub feet: Option<EquipmentItem>,
}

impl EntityEquipmentSlots {
    /// `true` when no armor slot carries a stack.
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.chest.is_none() && self.legs.is_none() && self.feet.is_none()
    }

    /// Vanilla `EquipmentSlot` bitmask matching `EntityRigPose::armor_slots`
    /// (`ARMOR_SLOT_*` in `megu_client_mesh::entity_rig`): the slots
    /// `HumanoidArmorLayer.setPartVisibility` (`gol` 87-249) would paint for
    /// the worn pieces. Only wearable armor counts — the `*_helmet` /
    /// `*_chestplate` / `*_leggings` / `*_boots` families. Non-armor
    /// equippables share the wire slots (carved-pumpkin and mob-head gear
    /// on head, the elytra on chest) but render through `CustomHeadLayer` /
    /// `ElytraLayer`, never the armor shells, so they must not raise a bit.
    /// `0` when nothing wearable is worn.
    pub fn armor_slot_mask(&self) -> u8 {
        let armor = |item: &Option<EquipmentItem>, suffix: &str| {
            u8::from(
                item.as_ref()
                    .is_some_and(|item| normalize_token(&item.item_name).ends_with(suffix)),
            )
        };
        (armor(&self.head, "_helmet") * ARMOR_SLOT_HEAD)
            | (armor(&self.chest, "_chestplate") * ARMOR_SLOT_CHEST)
            | (armor(&self.legs, "_leggings") * ARMOR_SLOT_LEGS)
            | (armor(&self.feet, "_boots") * ARMOR_SLOT_FEET)
    }

    /// Vanilla `ElytraLayer.render`'s chest-slot predicate (`goe` 22-32):
    /// the chest equipment stack's item is `minecraft:elytra`.
    pub fn chest_slot_has_elytra(&self) -> bool {
        self.chest
            .as_ref()
            .is_some_and(|item| item.item_name == "elytra" || item.item_name.ends_with(":elytra"))
    }
}

/// Appearance query for a player or mob. `variant` is the primary mob variant
/// (cat type, rabbit type, fox color, frog temperature, axolotl color, parrot
/// color, panda personality, horse color, wolf biome, shulker color or boat
/// wood); specialized state uses the named fields.
#[derive(Clone, Debug, Default)]
pub struct EntityAppearanceQuery<'a> {
    pub entity_type_id: Option<u16>,
    pub entity_name: Option<&'a str>,
    pub uuid: Option<[u8; 16]>,
    pub variant: Option<&'a str>,
    /// Raw String-serialized variant metadata (`EntityVisualState::
    /// mob_variant_text`), e.g. `MushroomCow.DATA_TYPE`'s `"red"`/`"brown"`.
    /// Owned because the wire string has no `'static` facts-table backing.
    pub variant_text: Option<String>,
    /// `TropicalFish.DATA_VARIANT` (`cge.d`, Int slot 17): the packed variant
    /// word `cge.a(pattern, body_dye, pattern_dye)` — low 16 bits the `cge.b`
    /// pattern id, bits 16..=23 the body `DyeColor` id, bits 24..=31 the
    /// pattern `DyeColor` id.
    pub tropical_fish_variant: Option<i32>,
    pub color: Option<&'a str>,
    pub sheared: bool,
    pub powered: bool,
    pub tame: bool,
    pub angry: bool,
    pub marking: Option<&'a str>,
    pub horse_armor: Option<&'a str>,
    pub collar_color: Option<&'a str>,
    pub villager_biome: Option<&'a str>,
    pub villager_profession: Option<&'a str>,
    /// Vanilla level 1..=5 (`stone`..`emerald` badges); zero means novice.
    pub villager_level: u8,
    pub equipment: EntityEquipmentSlots,
    /// Worn `minecraft:trim` facts per armor slot — `HumanoidArmorLayer`'s
    /// second pass over each trimmed piece. Empty means "no trim facts
    /// transported", which stages no trim overlay at all.
    pub armor_trims: EntityArmorTrims,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TexturePixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl TexturePixels {
    fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        (width != 0 && height != 0 && rgba.len() == expected).then_some(Self {
            width,
            height,
            rgba,
        })
    }

    fn area(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DynamicPlayerAppearance {
    skin: TexturePixels,
    slim: bool,
    cape: Option<TexturePixels>,
}

#[derive(Clone, Copy, Debug)]
struct CarrierSlot {
    entity_type_id: u16,
    path: &'static str,
}

#[derive(Clone, Debug)]
struct CompositePlacement {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[derive(Clone, Debug)]
struct PackedComposite {
    width: u32,
    height: u32,
    placements: BTreeMap<String, CompositePlacement>,
    png: Vec<u8>,
}

/// One `minecraft:trim_material` registry entry, in registry order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrimMaterialEntry {
    /// `asset_name` — the `paletted_permutations` suffix a trim sheet is
    /// re-emitted under (`trims/models/armor/<pattern>_<asset_name>`).
    asset_name: String,
    /// `override_armor_materials`: equipment-asset id -> override suffix. An
    /// iron trim on iron armor paints `iron_darker`, an iron trim on diamond
    /// armor `iron`.
    overrides: BTreeMap<String, String>,
}

/// Everything the `armor_trims` palette permutation needs, read from data the
/// install already ships.
///
/// * `materials` / `patterns` — the jar's `data/minecraft/trim_material/*.json`
///   and `trim_pattern/*.json` registry entries. [`VanillaOfficialExtras`]
///   indexes them into a `BTreeMap`, whose order is the datapack path order —
///   the order the synced registry assigns ids by, exactly like the
///   `painting_variant` catalog next door.
/// * `palettes` — the atlas's own `paletted_permutations` suffix list
///   (`world_facts::atlas_permutations("armor_trims")`), keyed to the palette
///   pixels [`VanillaAtlasExtras`] decoded.
/// * `sheets` — the per-pattern trim model sheets, recoloured at materialisation
///   time by [`recolor_armor_trim`].
///
/// Nothing here is a compiled-in pattern, material or palette stop.
#[derive(Clone, Debug, Default)]
struct ArmorTrimCatalog {
    materials: Vec<TrimMaterialEntry>,
    patterns: Vec<String>,
    /// `trims/color_palettes/trim_palette.png` — the palette key every trim
    /// sheet's texels are matched against before the material palette replaces
    /// them.
    palette_key: Vec<u8>,
    /// material sprite suffix -> material palette RGBA.
    palettes: BTreeMap<String, Vec<u8>>,
    /// `(pattern, leggings)` -> the trim model sheet to recolour.
    sheets: BTreeMap<(String, bool), TexturePixels>,
}

impl ArmorTrimCatalog {
    /// `true` when a palette permutation can actually be run.
    fn can_synthesize(&self) -> bool {
        !self.palette_key.is_empty() && !self.palettes.is_empty() && !self.sheets.is_empty()
    }
}

/// The `palette_key` of `assets/minecraft/atlases/armor_trims.json`: the trim
/// atlas is one `paletted_permutations` source whose base palette is
/// `trims/color_palettes/trim_palette` and whose permutations are the material
/// palettes beside it. This is the single vanilla asset id the atlas document
/// names as its key — the permutations it enumerates are data, not this.
const ARMOR_TRIM_PALETTE_KEY: &str = "trim_palette";

/// Ceiling on lazily synthesized trim sprites.
///
/// A trim sprite is only synthesized for a pattern × material × model triple
/// somebody actually wears, so a session converges on a handful. The bound
/// exists because the entity atlas is re-packed and re-uploaded per
/// materialisation: an adversarial `minecraft:trim` component could otherwise
/// ask for the whole 18 × 14 × 2 macro (~4 MB of atlas VRAM) and a rebuild
/// every frame.
const MAX_ARMOR_TRIM_SPRITES: usize = 64;

/// Extended entity/player appearance atlas with explicit upload revisioning.
///
/// `revision` starts at zero for the initially constructed atlas and increments
/// only when a dynamic player skin or cape changes the pixels. `dirty` is true
/// initially and after every revision bump; `take_dirty`/`mark_uploaded` clear
/// it after `renderer.upload_entity_texture_atlas(atlas.atlas())`.
#[derive(Clone, Debug)]
pub struct RuntimeEntityAppearanceAtlas {
    atlas: VanillaEntityTextureAtlas,
    revision: u64,
    dirty: bool,
    direct_png_entries: BTreeMap<String, Vec<u8>>,
    composite_sources: BTreeMap<String, TexturePixels>,
    dynamic_players: BTreeMap<[u8; 16], DynamicPlayerAppearance>,
    texture_uvs: BTreeMap<String, [f32; 4]>,
    /// `minecraft:painting_variant` registry asset ids in registry order —
    /// the index a wire `PaintingVariant` id resolves through. Populated
    /// from the jar's `data/minecraft/painting_variant/*.json` entries,
    /// whose datapack path order is the registry order the synced
    /// `minecraft:painting_variant` registry assigns ids by.
    painting_variants: Vec<String>,
    /// `HumanoidArmorLayer.renderTrim`'s pattern/material registries, palettes
    /// and trim model sheets — the inputs one worn trim sprite's palette
    /// permutation runs over.
    armor_trims: ArmorTrimCatalog,
    /// Trim sprites synthesized so far, bounded by
    /// [`MAX_ARMOR_TRIM_SPRITES`].
    materialized_armor_trims: usize,
    /// `trims/models/armor/...` keys synthesized since the last
    /// [`Self::flush_armor_trims`] — the batch one re-pack pays for.
    staged_armor_trims: Vec<String>,
    /// Keys the packed atlas could not address and that are therefore retired.
    ///
    /// Re-staging one would re-pack the atlas every refresh forever, so the
    /// retirement is permanent for this atlas instance: the composite binning
    /// depends on the whole catalog's area, which a later player skin or
    /// resource-pack reload can change, but the cost of re-testing a retired
    /// key is an atlas re-pack and a full re-resolve of every entity. The note
    /// in [`Self::flush_armor_trims`] is the observable record instead.
    dropped_armor_trims: BTreeSet<String>,
    /// Whether the "armor trim sprites exceed the bound" note was already
    /// reported — the observable record of the bounded path.
    armor_trim_bound_reported: bool,
    /// Whether the "packed atlas cannot address a trim sprite" note was already
    /// reported — the observable record of the carrier-cap drop.
    armor_trim_dropped_reported: bool,
    /// Composite-catalog entries `official_composite_catalog` could not
    /// resolve from the official extras or atlas extras and filled with
    /// `procedural_texture` — the observable count of the placeholder path.
    procedural_composites: usize,
}

impl RuntimeEntityAppearanceAtlas {
    /// Build a unified atlas from the existing representative entity atlas and
    /// the complete official extras catalog.
    pub fn new(base_atlas: &VanillaEntityTextureAtlas, extras: &VanillaOfficialExtras) -> Self {
        Self::new_with_atlas_extras(base_atlas, extras, None)
    }

    /// [`Self::new`] plus the shared atlas-extras loader that owns
    /// `textures/painting/` pixels — `VanillaOfficialExtras` only decodes
    /// `textures/entity/`, so painting variant sheets arrive through
    /// [`VanillaAtlasExtras::texture`]. `None` keeps deterministic
    /// placeholders for every painting sheet.
    pub fn new_with_atlas_extras(
        base_atlas: &VanillaEntityTextureAtlas,
        extras: &VanillaOfficialExtras,
        atlas_extras: Option<&VanillaAtlasExtras>,
    ) -> Self {
        let direct_images = extract_base_images(base_atlas);
        let direct_png_entries: BTreeMap<String, Vec<u8>> = direct_images
            .iter()
            .filter_map(|(path, image)| {
                encode_png_rgba(image.width, image.height, &image.rgba)
                    .map(|png| (path.clone(), png))
            })
            .collect();
        let (mut composite_sources, procedural_composites) =
            official_composite_catalog(extras, atlas_extras);
        if !composite_sources.is_empty() && dynamic_carrier_slots(&composite_sources).is_empty() {
            // Clean-checkout fallback when vanilla_world_facts_1211.json is absent:
            // provisional entity paths do not overlap the official composite catalog,
            // so preserve base entity textures inside `composite_sources` so carrier
            // slots keep every entity's original pixels intact.
            for (path, image) in &direct_images {
                composite_sources
                    .entry(canonical_key(path))
                    .or_insert_with(|| image.clone());
            }
        }
        if procedural_composites > 0 {
            eprintln!(
                "megu-client: entity appearance: {procedural_composites} composite \
                 textures unresolved; player skins, armor layers, entity \
                 variants, paintings and glints render procedural placeholders"
            );
        }
        let armor_trims = armor_trim_catalog(extras, atlas_extras);
        let mut out = Self {
            atlas: base_atlas.clone(),
            revision: 0,
            dirty: true,
            direct_png_entries,
            composite_sources,
            dynamic_players: BTreeMap::new(),
            texture_uvs: BTreeMap::new(),
            painting_variants: painting_variant_assets(extras),
            armor_trims,
            materialized_armor_trims: 0,
            staged_armor_trims: Vec::new(),
            dropped_armor_trims: BTreeSet::new(),
            armor_trim_bound_reported: false,
            armor_trim_dropped_reported: false,
            procedural_composites,
        };
        out.rebuild_atlas();
        out
    }

    /// GPU-uploadable atlas pixels. UVs for the extended appearance resolver
    /// are exposed through [`Self::texture_uv`], [`Self::resolve_entity`] and
    /// [`Self::resolve_ber`].
    pub fn atlas(&self) -> &VanillaEntityTextureAtlas {
        &self.atlas
    }

    /// Composite textures still on `procedural_texture` placeholders —
    /// nonzero means the official extras or atlas extras could not supply
    /// every skin/armor/entity/painting sheet (reported once at build).
    pub fn procedural_composite_count(&self) -> usize {
        self.procedural_composites
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn dirty(&self) -> bool {
        self.is_dirty()
    }

    /// Return and clear the upload-needed flag in one call.
    pub fn take_dirty(&mut self) -> bool {
        let dirty = self.dirty;
        self.dirty = false;
        dirty
    }

    /// Mark the current revision as uploaded to the GPU.
    pub fn mark_uploaded(&mut self) {
        self.dirty = false;
    }

    /// Insert or replace a downloaded Mojang skin/cape. Returns `true` only
    /// when the visual pixels or arm model changed and the atlas revision was
    /// bumped. Empty/default skin payloads remove a previous custom override.
    pub fn upsert_player_skin(&mut self, uuid: [u8; 16], resolved: &ResolvedPlayerSkin) -> bool {
        if uuid != resolved.uuid {
            return false;
        }
        let skin = if resolved.skin_rgba.is_empty() {
            None
        } else {
            normalize_skin_to_64x64(resolved.width, resolved.height, &resolved.skin_rgba)
                .ok()
                .and_then(|(width, height, rgba)| {
                    ((width, height) == (64, 64))
                        .then(|| TexturePixels::new(width, height, rgba))
                        .flatten()
                })
        };
        let cape = resolved
            .cape_rgba
            .as_ref()
            .and_then(|(width, height, rgba)| {
                let pixels = (*width as usize).checked_mul(*height as usize)?;
                (*width <= 512 && *height <= 512 && pixels <= MAX_CAPE_PIXELS)
                    .then(|| TexturePixels::new(*width, *height, rgba.clone()))
                    .flatten()
            });
        if resolved.skin_rgba.is_empty() {
            if self.dynamic_players.remove(&uuid).is_none() {
                return false;
            }
        } else {
            let Some(skin) = skin else {
                return false;
            };
            let next = DynamicPlayerAppearance {
                skin,
                slim: resolved.slim,
                cape,
            };
            if self.dynamic_players.get(&uuid) == Some(&next) {
                return false;
            }
            if !self.dynamic_players.contains_key(&uuid)
                && self.dynamic_players.len() >= MAX_DYNAMIC_PLAYER_SKINS
            {
                return false;
            }
            self.dynamic_players.insert(uuid, next);
        }

        let skin_key = dynamic_skin_key(uuid);
        let cape_key = dynamic_cape_key(uuid);
        self.composite_sources.remove(&skin_key);
        self.composite_sources.remove(&cape_key);
        if let Some(player) = self.dynamic_players.get(&uuid) {
            self.composite_sources.insert(skin_key, player.skin.clone());
            if let Some(cape) = &player.cape {
                self.composite_sources.insert(cape_key, cape.clone());
            }
        }
        self.rebuild_atlas();
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        true
    }

    /// Look up any canonical texture rectangle. Keys may be full asset paths,
    /// paths below `textures/`, entity-relative paths, or the resolver's
    /// canonical `entity/...` / `models/armor/...` keys.
    pub fn texture_uv(&self, key: &str) -> Option<[f32; 4]> {
        // Fast path for the canonical keys `resolve_entity` itself builds
        // (`dynamic_skin_key`, the layer paths): the map only ever holds
        // canonical keys, so a direct hit is the same answer `lookup_key` would
        // normalize to, and it costs no `String` on the per-entity staging path.
        if let Some(rect) = self.texture_uvs.get(key) {
            return Some(*rect);
        }
        self.texture_uvs.get(&lookup_key(key)).copied()
    }

    /// Current skin UV for a player UUID: a downloaded custom skin when one is
    /// present, otherwise the exact UUID-derived official default.
    pub fn player_skin_uv(&self, uuid: [u8; 16]) -> Option<[f32; 4]> {
        if self.dynamic_players.contains_key(&uuid) {
            return self.texture_uv(&dynamic_skin_key(uuid));
        }
        let (name, slim) = default_skin_for_uuid(uuid);
        self.texture_uv(&format!(
            "entity/player/{}/{name}.png",
            if slim { "slim" } else { "wide" }
        ))
    }

    /// Downloaded cape UV for a player UUID, if a cape was supplied.
    pub fn player_cape_uv(&self, uuid: [u8; 16]) -> Option<[f32; 4]> {
        self.dynamic_players
            .get(&uuid)
            .filter(|player| player.cape.is_some())
            .and_then(|_| self.texture_uv(&dynamic_cape_key(uuid)))
    }

    /// UV of the vanilla elytra layer sheet (`textures/entity/elytra.png`,
    /// the texture `ElytraLayer` binds). The rig's wing boxes still sample
    /// the procedural net until the port UV space can address a second
    /// sheet; this is the resolved atlas fact for that consumer.
    pub fn elytra_texture_uv(&self) -> Option<[f32; 4]> {
        self.texture_uv("entity/elytra.png")
    }

    /// `minecraft:painting_variant` registry asset id for a wire
    /// `PaintingVariant` id — the index into the synced registry the
    /// metadata value carries. `None` when the jar catalog did not provide
    /// the registry or the id is out of range.
    pub fn painting_variant_name(&self, id: i32) -> Option<&str> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.painting_variants.get(index))
            .map(String::as_str)
    }

    /// Resolve a complete entity appearance, including variant selection,
    /// state overlays, armor layers and player capes.
    pub fn resolve_entity(&self, query: &EntityAppearanceQuery<'_>) -> EntityVisualLayers {
        let name = query_entity_name(query);
        let mut out = EntityVisualLayers::default();
        if name == "player" || query.uuid.is_some() {
            self.resolve_player(query, &mut out);
        } else {
            out.base_uv = self.resolve_mob_base_uv(query, &name);
            if name == "tropical_fish" {
                self.apply_tropical_fish(query, &mut out);
            }
        }
        self.push_mob_state_overlays(query, &name, &mut out);
        self.push_equipment_overlays(query, &mut out);
        out
    }

    /// Resolve a colored/wood/variant block-entity texture rectangle.
    pub fn resolve_ber(&self, kind: &str, variant: &str) -> Option<[f32; 4]> {
        let kind = normalize_token(kind);
        let variant = normalize_token(variant);
        let key = match kind.as_str() {
            // The dyed sheets are `dyed_entity_textures` in
            // `megu_client::visual_facts`, so the dye set and the stem layout
            // come from the jar rather than from a name table here.
            "bed" => {
                let dye = if variant.is_empty() {
                    "red"
                } else {
                    variant.as_str()
                };
                let stem = visual_facts::active()
                    .and_then(|facts| facts.dyed_entity_texture("bed", dye))?;
                format!("{stem}.png")
            }
            "shulker" | "shulker_box" | "shulkerbox" => {
                if variant.is_empty() || variant == "undyed" || variant == "default" {
                    // The undyed sheet is not dye-parameterised, so it is not a
                    // dye fact and stays a single literal.
                    "entity/shulker/shulker.png".to_owned()
                } else {
                    let stem = visual_facts::active()
                        .and_then(|facts| facts.dyed_entity_texture("shulker", &variant))?;
                    format!("{stem}.png")
                }
            }
            "chest" | "trapped_chest" | "ender_chest" => {
                let base = match kind.as_str() {
                    "trapped_chest" => "trapped",
                    "ender_chest" => "ender",
                    _ => "normal",
                };
                let file = match variant.as_str() {
                    "" => base.to_owned(),
                    "left" => format!("{base}_left"),
                    "right" => format!("{base}_right"),
                    "christmas" => "christmas".to_owned(),
                    "christmas_left" => "christmas_left".to_owned(),
                    "christmas_right" => "christmas_right".to_owned(),
                    other => other.to_owned(),
                };
                format!("entity/chest/{file}.png")
            }
            "sign" | "standing_sign" => format!(
                "entity/signs/{}.png",
                if variant.is_empty() { "oak" } else { &variant }
            ),
            "hanging_sign" => format!(
                "entity/signs/hanging/{}.png",
                if variant.is_empty() { "oak" } else { &variant }
            ),
            "banner" | "standing_banner" | "wall_banner" => "entity/banner_base.png".to_owned(),
            "shield" => {
                if variant == "nopattern" || variant == "no_pattern" {
                    "entity/shield_base_nopattern.png".to_owned()
                } else {
                    "entity/shield_base.png".to_owned()
                }
            }
            other => {
                let fixed = ber_texture_path_for_name(other)?;
                canonical_key(fixed)
            }
        };
        self.texture_uv(&key)
    }

    fn rebuild_atlas(&mut self) {
        // Carrier slots are every entity path the extended catalog can
        // preserve inside a composite bin — a selected slot's direct PNG is
        // dropped from the zip below, so only paths whose canonical key is
        // packed into a composite may carry one.
        let mut slots = dynamic_carrier_slots(&self.composite_sources);
        if slots.is_empty() && !self.composite_sources.is_empty() {
            // Clean-checkout fallback when vanilla_world_facts_1211.json is absent:
            // provisional `entity/<name>/<name>.png` paths do not overlap the
            // official composite catalog, so prefer carrier slots without a
            // direct PNG entry and fall back to any entity carrier slot.
            // Deduplicate `path` so two composite bins never collide on the same
            // archive entry name (e.g. when every entity maps to `unknown`).
            let mut seen_paths = BTreeSet::new();
            slots = (0..130u16)
                .filter_map(|entity_type_id| {
                    let path = entity_texture_path_for_id(entity_type_id)?;
                    (!self.direct_png_entries.contains_key(path) && seen_paths.insert(path))
                        .then_some(CarrierSlot {
                            entity_type_id,
                            path,
                        })
                })
                .collect();
            if slots.is_empty() {
                let mut seen_paths = BTreeSet::new();
                slots = (0..130u16)
                    .filter_map(|entity_type_id| {
                        let path = entity_texture_path_for_id(entity_type_id)?;
                        seen_paths.insert(path).then_some(CarrierSlot {
                            entity_type_id,
                            path,
                        })
                    })
                    .collect();
            }
        }
        let packed = pack_composite_entries(&self.composite_sources, slots.len());
        let used = packed.len().min(slots.len());
        let selected_paths: BTreeSet<&str> =
            slots.iter().take(used).map(|slot| slot.path).collect();
        let mut zip_inputs: Vec<(&str, &[u8])> = Vec::new();
        for (path, png) in &self.direct_png_entries {
            if !selected_paths.contains(path.as_str()) {
                zip_inputs.push((path, png));
            }
        }
        for (slot, composite) in slots.iter().zip(packed.iter()) {
            zip_inputs.push((slot.path, &composite.png));
        }
        let jar = build_stored_zip(&zip_inputs);
        self.atlas = load_vanilla_entity_atlas_from_jar_bytes(&jar, &[]);

        let mut uvs = BTreeMap::new();
        for entity_type_id in 0..130u16 {
            let Some(path) = entity_texture_path_for_id(entity_type_id) else {
                continue;
            };
            if selected_paths.contains(path) {
                continue;
            }
            if let Some(uv) = self.atlas.entity_uv(entity_type_id) {
                uvs.entry(canonical_key(path)).or_insert(uv);
            }
        }
        for &name in ber_palette_names() {
            if let (Some(path), Some(uv)) =
                (ber_texture_path_for_name(name), self.atlas.ber_uv(name))
            {
                uvs.entry(canonical_key(path)).or_insert(uv);
            }
        }
        let selected_keys: BTreeSet<String> = selected_paths
            .iter()
            .map(|path| canonical_key(path))
            .collect();
        for (slot, composite) in slots.iter().zip(packed.iter()) {
            let Some(outer) = self.atlas.entity_uv(slot.entity_type_id) else {
                continue;
            };
            for (key, place) in &composite.placements {
                let uv = subrect_uv(outer, composite.width, composite.height, place);
                if selected_keys.contains(key) || !uvs.contains_key(key) {
                    uvs.insert(key.clone(), uv);
                }
            }
        }
        self.texture_uvs = uvs;
    }

    fn resolve_player(&self, query: &EntityAppearanceQuery<'_>, out: &mut EntityVisualLayers) {
        let uuid = query.uuid.unwrap_or([0; 16]);
        if let Some(player) = self.dynamic_players.get(&uuid) {
            out.base_uv = self.texture_uv(&dynamic_skin_key(uuid));
            out.slim_arms = player.slim;
            if player.cape.is_some() {
                if let Some(uv) = self.texture_uv(&dynamic_cape_key(uuid)) {
                    out.overlays.push(EntityOverlayLayer {
                        uv,
                        tint: [1.0, 1.0, 1.0],
                        emissive: false,
                        inflated: 0.0,
                        kind: EntityOverlayKind::Cape,
                    });
                }
            }
        } else {
            let (skin, slim) = default_skin_for_uuid(uuid);
            out.base_uv = self.texture_uv(&format!(
                "entity/player/{}/{skin}.png",
                if slim { "slim" } else { "wide" }
            ));
            out.slim_arms = slim;
        }
    }

    /// `TropicalFishRenderer` (`gna`) + `TropicalFishPatternLayer` (`gpf`).
    ///
    /// `cge.a(pattern, body_dye, pattern_dye)` packs the variant as
    /// `pattern.r | body_dye << 16 | pattern_dye << 24`, where `cge.b.r =
    /// shape.c | slot << 8` — `cge.a.a` is shape 0 (`tropical_a.png`),
    /// `cge.a.b` is shape 1 (`tropical_b.png`), and the slot 0..=5 selects
    /// `tropical_{shape}_pattern_{slot + 1}.png`. The renderer binds the base
    /// sheet by shape, calls `model.setColor(body_dye.d())` for the whole
    /// model (`gna.a`), and the pattern layer binds its sheet tinted by the
    /// pattern dye (`gpf.a`, `cge.t`). A missing, negative or out-of-range
    /// word keeps the registered `tropical_a.png` base — the sheet the
    /// `DATA_VARIANT` zero default resolves to.
    fn apply_tropical_fish(&self, query: &EntityAppearanceQuery<'_>, out: &mut EntityVisualLayers) {
        let Some(packed) = query
            .tropical_fish_variant
            .and_then(|word| u32::try_from(word).ok())
        else {
            return;
        };
        let Some((shape, slot, body_dye, pattern_dye)) = tropical_fish_variant_parts(packed) else {
            return;
        };
        let (Some(body), Some(pattern)) = (dye_id_color(body_dye), dye_id_color(pattern_dye))
        else {
            return;
        };
        let shape_name = if shape == 0 { "a" } else { "b" };
        if shape != 0 {
            if let Some(uv) = self.texture_uv(&format!("entity/fish/tropical_{shape_name}.png")) {
                out.base_uv = Some(uv);
            }
        }
        out.base_tint = Some(body);
        self.push_overlay(
            out,
            &format!("entity/fish/tropical_{shape_name}_pattern_{}.png", slot + 1),
            EntityOverlayKind::TropicalFishPattern,
            pattern,
            false,
            0.02,
        );
    }

    fn resolve_mob_base_uv(
        &self,
        query: &EntityAppearanceQuery<'_>,
        name: &str,
    ) -> Option<[f32; 4]> {
        if let Some(key) = variant_base_key(query, name) {
            if let Some(uv) = self.texture_uv(&key) {
                return Some(uv);
            }
        }
        let id = query.entity_type_id.or_else(|| entity_id_for_name(name))?;
        let path = entity_texture_path_for_id(id)?;
        self.texture_uv(&canonical_key(path))
    }

    fn push_mob_state_overlays(
        &self,
        query: &EntityAppearanceQuery<'_>,
        name: &str,
        out: &mut EntityVisualLayers,
    ) {
        match name {
            "sheep" if !query.sheared => {
                let color = query
                    .color
                    .or(query.variant)
                    .map(normalize_token)
                    .filter(|color| !color.is_empty())
                    .unwrap_or_else(|| "white".to_owned());
                self.push_overlay(
                    out,
                    "entity/sheep/sheep_fur.png",
                    EntityOverlayKind::SheepWool,
                    dye_color(&color),
                    false,
                    0.05,
                );
            }
            "creeper" if query.powered => {
                self.push_overlay(
                    out,
                    "entity/creeper/creeper_armor.png",
                    EntityOverlayKind::CreeperCharge,
                    // `gog`/`gny` pass `-8355712` = `0xFF808080` as the layer
                    // colour — the vertex colour the `energy_swirl` stage
                    // multiplies into the charge texel.
                    [128.0 / 255.0; 3],
                    false,
                    0.2,
                );
            }
            "spider" | "cave_spider" => {
                self.push_overlay(
                    out,
                    "entity/spider_eyes.png",
                    EntityOverlayKind::EmissiveEyes,
                    [1.0, 1.0, 1.0],
                    true,
                    0.0,
                );
            }
            "enderman" => {
                self.push_overlay(
                    out,
                    "entity/enderman/enderman_eyes.png",
                    EntityOverlayKind::EmissiveEyes,
                    [1.0, 1.0, 1.0],
                    true,
                    0.0,
                );
            }
            "phantom" => {
                self.push_overlay(
                    out,
                    "entity/phantom_eyes.png",
                    EntityOverlayKind::EmissiveEyes,
                    [1.0, 1.0, 1.0],
                    true,
                    0.0,
                );
            }
            "breeze" => {
                self.push_overlay(
                    out,
                    "entity/breeze/breeze_eyes.png",
                    EntityOverlayKind::EmissiveEyes,
                    [1.0, 1.0, 1.0],
                    true,
                    0.0,
                );
            }
            "warden" => {
                self.push_overlay(
                    out,
                    "entity/warden/warden_bioluminescent_layer.png",
                    EntityOverlayKind::EmissiveEyes,
                    [1.0, 1.0, 1.0],
                    true,
                    0.0,
                );
            }
            "wolf" | "cat" if query.tame => {
                let color = query
                    .collar_color
                    .map(normalize_token)
                    .filter(|color| !color.is_empty())
                    .unwrap_or_else(|| "red".to_owned());
                let (sheet, kind) = if name == "cat" {
                    ("entity/cat/cat_collar.png", EntityOverlayKind::CatCollar)
                } else {
                    ("entity/wolf/wolf_collar.png", EntityOverlayKind::WolfCollar)
                };
                self.push_overlay(out, sheet, kind, dye_color(&color), false, 0.02);
            }
            "horse" => {
                if let Some(marking) = query.marking.map(normalize_token).filter(|m| !m.is_empty())
                {
                    self.push_overlay(
                        out,
                        &format!("entity/horse/horse_markings_{marking}.png"),
                        EntityOverlayKind::HorseMarking,
                        [1.0, 1.0, 1.0],
                        false,
                        0.01,
                    );
                }
                if let Some(armor) = query
                    .horse_armor
                    .map(normalize_token)
                    .filter(|armor| !armor.is_empty())
                {
                    self.push_overlay(
                        out,
                        &format!("entity/horse/armor/horse_armor_{armor}.png"),
                        EntityOverlayKind::HorseArmor,
                        [1.0, 1.0, 1.0],
                        false,
                        0.03,
                    );
                }
            }
            "villager" => {
                let biome = query
                    .villager_biome
                    .map(normalize_token)
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "plains".to_owned());
                self.push_overlay(
                    out,
                    &format!("entity/villager/type/{biome}.png"),
                    EntityOverlayKind::VillagerBiome,
                    [1.0, 1.0, 1.0],
                    false,
                    0.01,
                );
                if let Some(profession) = query
                    .villager_profession
                    .map(normalize_token)
                    .filter(|v| !v.is_empty() && v != "none")
                {
                    self.push_overlay(
                        out,
                        &format!("entity/villager/profession/{profession}.png"),
                        EntityOverlayKind::VillagerProfession,
                        [1.0, 1.0, 1.0],
                        false,
                        0.015,
                    );
                }
                // `VillagerProfessionLayer`'s `LEVEL_LOCATIONS`, indexed by
                // `Mth.clamp(level, 1, size())`.
                let level = villager_level_badge(query.villager_level);
                self.push_overlay(
                    out,
                    &format!("entity/villager/profession_level/{level}.png"),
                    EntityOverlayKind::VillagerLevel,
                    [1.0, 1.0, 1.0],
                    false,
                    0.02,
                );
            }
            _ => {}
        }
    }

    /// Vanilla `HumanoidArmorLayer.render` for every worn piece: layer 1 for
    /// head/chest/feet and layer 2 for the legs, the dyeable `_overlay` layer
    /// when the material ships one, `renderTrim`'s pattern sprite when the
    /// stack carries `minecraft:trim`, and — when `ItemStack.hasFoil()` — the
    /// `ARMOR_ENTITY_GLINT` pass over the same mesh with
    /// `misc/enchanted_glint_entity.png`.
    fn push_equipment_overlays(
        &self,
        query: &EntityAppearanceQuery<'_>,
        out: &mut EntityVisualLayers,
    ) {
        let equipment = &query.equipment;
        let trims = &query.armor_trims;
        for (item, trim, layer, slot, kind, trim_kind) in [
            (
                equipment.head.as_ref(),
                trims.head,
                1,
                EquipSlot::Head,
                EntityOverlayKind::ArmorLayer1,
                EntityOverlayKind::ArmorTrimHead,
            ),
            (
                equipment.chest.as_ref(),
                trims.chest,
                1,
                EquipSlot::Chest,
                EntityOverlayKind::ArmorLayer1,
                EntityOverlayKind::ArmorTrimChest,
            ),
            (
                equipment.legs.as_ref(),
                trims.legs,
                2,
                EquipSlot::Legs,
                EntityOverlayKind::ArmorLayer2,
                EntityOverlayKind::ArmorTrimLegs,
            ),
            (
                equipment.feet.as_ref(),
                trims.feet,
                1,
                EquipSlot::Feet,
                EntityOverlayKind::ArmorLayer1,
                EntityOverlayKind::ArmorTrimFeet,
            ),
        ] {
            let Some(item) = item else { continue };
            let Some(asset) = self.armor_asset(&item.item_name, slot) else {
                continue;
            };
            let base_key = format!("models/armor/{asset}_layer_{layer}.png");
            let overlay_key = format!("models/armor/{asset}_layer_{layer}_overlay.png");
            let dyed = self.texture_uv(&overlay_key).is_some();
            let inflate = armor_inflation(layer);
            let tint = match (item.tint, dyed) {
                (Some(tint), _) => tint,
                (None, true) => VANILLA_DYED_ARMOR_DEFAULT_TINT,
                (None, false) => [1.0, 1.0, 1.0],
            };
            self.push_overlay(out, &base_key, kind, tint, false, inflate);
            if dyed {
                self.push_overlay(
                    out,
                    &overlay_key,
                    kind,
                    [1.0, 1.0, 1.0],
                    false,
                    inflate + 0.005,
                );
            }
            // `HumanoidArmorLayer.renderTrim` (`gol.a(jm,…)`): the trimmed
            // piece re-renders its own slot model a second time with the
            // pre-paletted pattern sprite. The sprite is already the trim
            // colour — vanilla writes no vertex colour here — and the geometry
            // is the rig's `renderTrim` shell, which carries
            // `ARMOR_TRIM_SHELL_OFFSET` rather than a staging inflate.
            if let Some(trim) = trim {
                if let Some(uv) = self.armor_trim_uv(&trim, &asset, layer == 2) {
                    out.overlays.push(EntityOverlayLayer {
                        uv,
                        tint: [1.0, 1.0, 1.0],
                        emissive: false,
                        inflated: 0.0,
                        kind: trim_kind,
                    });
                }
            }
            if item.glint {
                // The foil is recorded, not painted: `enchanted_glint_entity`
                // has no texels below `GLINT_DISCARD_ALPHA` to discard and no
                // alpha in the file, so a lit overlay would cover the piece.
                out.armor_glint = true;
            }
        }
    }

    /// Stage `HumanoidArmorLayer.renderTrim`'s sprite for every worn trimmed
    /// piece of one entity, so the read-only resolver can bind them after
    /// [`Self::flush_armor_trims`].
    ///
    /// The palette permutation is the one the `armor_trims` atlas performs:
    /// each texel of the pattern's model sheet that matches a `trim_palette`
    /// stop becomes the material palette's colour at that stop
    /// ([`recolor_armor_trim`]). Vanilla resolves all 18 × 14 × 2 sprites up
    /// front because its atlas is one stitched texture; this atlas is built
    /// from a packed archive, so a sprite is synthesized the first time
    /// somebody wears that pattern × material × model triple — an untrimmed or
    /// bare world therefore pays nothing, and [`MAX_ARMOR_TRIM_SPRITES`] bounds
    /// the total.
    ///
    /// Nothing is re-packed here: a refresh stages every worn piece of every
    /// entity and flushes once, so a wearer with four different trims costs one
    /// re-pack per refresh rather than one per sprite.
    pub fn stage_worn_armor_trims(
        &mut self,
        equipment: &EntityEquipmentSlots,
        trims: &EntityArmorTrims,
    ) -> usize {
        let mut staged = 0usize;
        for (item, trim, slot) in [
            (equipment.head.as_ref(), trims.head, EquipSlot::Head),
            (equipment.chest.as_ref(), trims.chest, EquipSlot::Chest),
            (equipment.legs.as_ref(), trims.legs, EquipSlot::Legs),
            (equipment.feet.as_ref(), trims.feet, EquipSlot::Feet),
        ] {
            let (Some(item), Some(trim)) = (item, trim) else {
                continue;
            };
            let Some(asset) = self.armor_asset(&item.item_name, slot) else {
                continue;
            };
            let leggings = slot == EquipSlot::Legs;
            staged += usize::from(self.stage_armor_trim(&trim, &asset, leggings));
        }
        staged
    }

    /// Synthesize one trim sprite into the packed catalog, without re-packing.
    ///
    /// `true` only when a new sprite was synthesized. A triple whose sheet,
    /// palette or registry entry is missing answers `false` and stages no trim
    /// overlay: the piece keeps its armor rather than painting a guessed or
    /// skin-coloured shell.
    pub fn stage_armor_trim(
        &mut self,
        trim: &ArmorTrim,
        armor_asset: &str,
        leggings: bool,
    ) -> bool {
        let Some((pattern, material)) = self.armor_trim_facts(trim, armor_asset) else {
            return false;
        };
        let key = armor_trim_sprite_key(&pattern, &material, leggings);
        if self.texture_uvs.contains_key(&key)
            || self.staged_armor_trims.contains(&key)
            || self.dropped_armor_trims.contains(&key)
        {
            return false;
        }
        if self.materialized_armor_trims + self.staged_armor_trims.len() >= MAX_ARMOR_TRIM_SPRITES {
            if !self.armor_trim_bound_reported {
                self.armor_trim_bound_reported = true;
                eprintln!(
                    "megu-client: entity appearance: armor trim sprites capped at \
                     {MAX_ARMOR_TRIM_SPRITES}; further trimmed pieces render their armor \
                     with no trim overlay"
                );
            }
            return false;
        }
        let Some(pixels) = self.synthesize_armor_trim(&pattern, &material, leggings) else {
            return false;
        };
        self.composite_sources.insert(key.clone(), pixels);
        self.staged_armor_trims.push(key);
        true
    }

    /// Re-pack the atlas once for everything [`Self::stage_armor_trim`] added
    /// since the last flush, and return how many sprites the atlas can now
    /// address.
    ///
    /// A re-pack moves every composite placement, so this bumps the revision
    /// and marks the atlas dirty even when no staged sprite survived: the
    /// caller must re-upload before anything resolves against the new UVs.
    pub fn flush_armor_trims(&mut self) -> usize {
        if self.staged_armor_trims.is_empty() {
            return 0;
        }
        let staged = std::mem::take(&mut self.staged_armor_trims);
        self.rebuild_atlas();
        let mut materialized = 0usize;
        let mut dropped = 0usize;
        for key in staged {
            if self.texture_uvs.contains_key(&key) {
                materialized += 1;
            } else {
                // `pack_composite_entries`' carrier-count cap can drop a
                // composite entry. Retrying it every refresh would re-pack the
                // atlas forever, so the key is retired here and refused by
                // `stage_armor_trim` from now on.
                self.composite_sources.remove(&key);
                self.dropped_armor_trims.insert(key);
                dropped += 1;
            }
        }
        if dropped > 0 && !self.armor_trim_dropped_reported {
            self.armor_trim_dropped_reported = true;
            eprintln!(
                "megu-client: entity appearance: the packed entity atlas could not address \
                 {dropped} armor trim sprite(s); those pieces render their armor with no \
                 trim overlay"
            );
        }
        self.materialized_armor_trims = self.materialized_armor_trims.saturating_add(materialized);
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        materialized
    }

    /// The atlas window of a worn piece's `renderTrim` sprite, or `None` when
    /// the install carries no such sprite (see [`Self::stage_armor_trim`]).
    fn armor_trim_uv(
        &self,
        trim: &ArmorTrim,
        armor_asset: &str,
        leggings: bool,
    ) -> Option<[f32; 4]> {
        let (pattern, material) = self.armor_trim_facts(trim, armor_asset)?;
        self.texture_uv(&armor_trim_sprite_key(&pattern, &material, leggings))
    }

    /// The `(pattern asset id, material asset name)` a trimmed piece paints.
    ///
    /// The material is the trim material's `asset_name` unless
    /// `trim_material/<material>.json` overrides it for this equipment asset
    /// (`override_armor_materials`: `minecraft:iron` -> `iron_darker`), which is
    /// why the worn armor's asset stem is an input. Both lookups are registry
    /// ids resolved through the catalog's datapack order.
    fn armor_trim_facts(&self, trim: &ArmorTrim, armor_asset: &str) -> Option<(String, String)> {
        let material = self
            .armor_trims
            .materials
            .get(usize::try_from(trim.material).ok()?)?;
        let pattern = self
            .armor_trims
            .patterns
            .get(usize::try_from(trim.pattern).ok()?)?;
        let material = material
            .overrides
            .get(armor_asset)
            .unwrap_or(&material.asset_name);
        (!pattern.is_empty() && !material.is_empty()).then(|| (pattern.clone(), material.clone()))
    }

    /// Run the `armor_trims` palette permutation for one triple.
    fn synthesize_armor_trim(
        &self,
        pattern: &str,
        material: &str,
        leggings: bool,
    ) -> Option<TexturePixels> {
        if !self.armor_trims.can_synthesize() {
            return None;
        }
        let key = (pattern.to_owned(), leggings);
        let sheet = self.armor_trims.sheets.get(&key)?;
        let palette = self.armor_trims.palettes.get(material)?;
        let rgba = recolor_armor_trim(&sheet.rgba, &self.armor_trims.palette_key, palette)?;
        TexturePixels::new(sheet.width, sheet.height, rgba)
    }

    /// The armor layer asset stem for a worn item, resolved against the armor
    /// textures this atlas actually packed.
    ///
    /// Vanilla keys the layer texture on `Equippable.asset_id`, which vanilla
    /// only code-registers in `Items.<clinit>` (`Equippable.armor(...)`); no
    /// datapack file carries it and the item-component extractor that would
    /// publish it does not exist yet. Until it does, the stem is the longest
    /// armor asset in the atlas that the item id starts with
    /// (`diamond_chestplate` -> `diamond`, `golden_chestplate` -> `gold`,
    /// `turtle_helmet` -> `turtle`), guarded by the vanilla equip slot so a
    /// non-armor stack in an armor slot resolves no layer at all.
    fn armor_asset(&self, item_name: &str, slot: EquipSlot) -> Option<String> {
        if equip_slot(item_name) != Some(slot) {
            return None;
        }
        let item = normalize_token(item_name);
        self.texture_uvs
            .keys()
            .filter_map(|key| key.strip_prefix("models/armor/"))
            .filter_map(|key| key.split("_layer_").next())
            .filter(|asset| !asset.is_empty() && item.starts_with(*asset))
            .max_by_key(|asset| asset.len())
            .map(str::to_owned)
    }

    fn push_overlay(
        &self,
        out: &mut EntityVisualLayers,
        key: &str,
        kind: EntityOverlayKind,
        tint: [f32; 3],
        emissive: bool,
        inflated: f32,
    ) {
        if let Some(uv) = self.texture_uv(key) {
            out.overlays.push(EntityOverlayLayer {
                uv,
                tint,
                emissive,
                inflated,
                kind,
            });
        }
    }
}

/// `VillagerProfessionLayer`'s profession-level badge sheet for level `1..=5`.
///
/// Vanilla fills `LEVEL_LOCATIONS` in its static initializer
/// (`gpg.<clinit>` invoking `gpg.a(Int2ObjectOpenHashMap)`: `put(1, "stone")`,
/// `put(2, "iron")`, `put(3, "gold")`, `put(4, "emerald")`, `put(5,
/// "diamond")`) and reads it back with `Mth.clamp(data.getLevel(), 1,
/// LEVEL_LOCATIONS.size())` — so the journeyman badge is `gold`, the **expert**
/// badge is `emerald` and the **master** badge is `diamond`. The level is
/// clamped, not defaulted: an out-of-range level renders the nearest end badge.
fn villager_level_badge(level: u8) -> &'static str {
    match level.clamp(1, 5) {
        1 => "stone",
        2 => "iron",
        3 => "gold",
        4 => "emerald",
        _ => "diamond",
    }
}

fn query_entity_name(query: &EntityAppearanceQuery<'_>) -> String {
    if let Some(name) = query.entity_name {
        return normalize_token(name);
    }
    query
        .entity_type_id
        .and_then(classify_entity_rig)
        .map(|spec| normalize_token(spec.name))
        .unwrap_or_default()
}

fn entity_id_for_name(name: &str) -> Option<u16> {
    let wanted = normalize_token(name);
    (0..130u16).find(|id| {
        classify_entity_rig(*id).is_some_and(|spec| normalize_token(spec.name) == wanted)
    })
}

fn variant_base_key(query: &EntityAppearanceQuery<'_>, name: &str) -> Option<String> {
    let variant = query.variant.map(normalize_token).unwrap_or_default();
    let color = query.color.map(normalize_token).unwrap_or_default();
    let key = match name {
        "horse" => {
            let color = match variant.as_str() {
                "" => "chestnut".to_owned(),
                "dark_brown" | "dark-brown" => "darkbrown".to_owned(),
                other => other.replace('-', "_"),
            };
            format!("entity/horse/horse_{}.png", color.replace('_', ""))
        }
        "wolf" => {
            let variant = match variant.as_str() {
                "" | "pale" | "wolf" => "pale".to_owned(),
                other => other.to_owned(),
            };
            let stem = if variant == "pale" {
                "wolf".to_owned()
            } else {
                format!("wolf_{variant}")
            };
            let stem = if query.angry {
                format!("{stem}_angry")
            } else if query.tame {
                format!("{stem}_tame")
            } else {
                stem
            };
            format!("entity/wolf/{stem}.png")
        }
        "cat" => format!(
            "entity/cat/{}.png",
            if variant.is_empty() {
                "tabby"
            } else {
                &variant
            }
        ),
        "rabbit" => format!(
            "entity/rabbit/{}.png",
            if variant.is_empty() {
                "black"
            } else {
                &variant
            }
        ),
        "fox" => match variant.as_str() {
            "" | "red" => "entity/fox/fox.png".to_owned(),
            "snow" | "snow_fox" | "white" => "entity/fox/snow_fox.png".to_owned(),
            "sleep" | "sleeping" | "fox_sleep" => "entity/fox/fox_sleep.png".to_owned(),
            "snow_sleep" | "snow_sleeping" | "snow_fox_sleep" => {
                "entity/fox/snow_fox_sleep.png".to_owned()
            }
            other => format!("entity/fox/{other}.png"),
        },
        "frog" => {
            let variant = if variant.is_empty() {
                "temperate"
            } else {
                variant.as_str()
            };
            if variant.ends_with("_frog") {
                format!("entity/frog/{variant}.png")
            } else {
                format!("entity/frog/{variant}_frog.png")
            }
        }
        "axolotl" => {
            let variant = if variant.is_empty() {
                "lucy"
            } else {
                variant.as_str()
            };
            if variant.starts_with("axolotl_") {
                format!("entity/axolotl/{variant}.png")
            } else {
                format!("entity/axolotl/axolotl_{variant}.png")
            }
        }
        "parrot" => {
            let variant = if variant.is_empty() {
                "red_blue"
            } else if variant == "gray" {
                "grey"
            } else {
                variant.as_str()
            };
            if variant.starts_with("parrot_") {
                format!("entity/parrot/{variant}.png")
            } else {
                format!("entity/parrot/parrot_{variant}.png")
            }
        }
        "panda" => match variant.as_str() {
            "" | "normal" | "panda" => "entity/panda/panda.png".to_owned(),
            other if other.ends_with("_panda") => format!("entity/panda/{other}.png"),
            other => format!("entity/panda/{other}_panda.png"),
        },
        "shulker" => {
            let color = if color.is_empty() { variant } else { color };
            if color.is_empty() || color == "undyed" || color == "default" {
                "entity/shulker/shulker.png".to_owned()
            } else {
                format!("entity/shulker/shulker_{color}.png")
            }
        }
        "boat" | "chest_boat" => {
            let wood = if variant.is_empty() {
                if color.is_empty() {
                    "oak".to_owned()
                } else {
                    color
                }
            } else {
                variant
            };
            let directory = if name == "chest_boat" {
                "chest_boat"
            } else {
                "boat"
            };
            format!("entity/{directory}/{wood}.png")
        }
        // `MushroomCowRenderer.getTextureLocation` (`glq.a`): the renderer's
        // static `Map<MushroomType, ResourceLocation>` picks
        // `brown_mooshroom.png` for `cfr.a.b` and `red_mooshroom.png`
        // otherwise — `cfr.a.a` ("red") is also the `DATA_TYPE` SynchedEntityData
        // default (`aka.a(cfr.class, ajy.e)`), so an absent/unknown string keeps
        // the red sheet exactly like vanilla's `t()` fallback.
        "mooshroom" => {
            let variant = query
                .variant_text
                .as_deref()
                .map(normalize_token)
                .unwrap_or_default();
            if variant == "brown" {
                "entity/cow/brown_mooshroom.png".to_owned()
            } else {
                "entity/cow/red_mooshroom.png".to_owned()
            }
        }
        // `PaintingVariant` metadata resolves through
        // `RuntimeEntityAppearanceAtlas::painting_variant_name` to the
        // variant's `asset_id`; the sheet is `textures/painting/<asset>.png`,
        // outside the `entity/` tree the rest of this table addresses. An
        // empty variant keeps the entity's registered base texture
        // (`painting/kebab.png` in `ENTITY_TEXTURE_PATHS`).
        "painting" if !variant.is_empty() => format!("painting/{variant}.png"),
        _ => return None,
    };
    Some(key)
}

/// Vanilla 1.21.1 armor-trim sprite id: the `armor_trims` atlas entry the
/// armor layer binds for one trimmed armor piece.
///
/// `assets/minecraft/atlases/armor_trims.json` is a single
/// `paletted_permutations` source, so every `trims/models/armor/<pattern>` and
/// `trims/models/armor/<pattern>_leggings` base texture is re-emitted once per
/// palette as `<texture>_<suffix>` — the resolver in `client-port` composes
/// exactly `"{namespace}:{path}{separator}{suffix}"`. The sprite key is
/// therefore `minecraft:trims/models/armor/` + pattern + (`_leggings` for the
/// layer-2 model) + `_` + the trim material's **asset name**.
///
/// That last token is not always the trim material's own id: a trim material
/// that shares the worn armor's material ships a `_darker` palette, declared in
/// data as `trim_material/<material>.json`'s
/// `"override_armor_materials": {"minecraft:<armor>": "<material>_darker"}`
/// (vanilla overrides iron, gold, diamond and netherite with their own armor
/// material). `material` is that already-resolved asset name, so an iron trim on
/// iron armor arrives as `iron_darker`. The override map belongs to the seam
/// that decoded the stack's components; deriving `_darker` here from a name
/// match would be a hand-written trim table *and* would darken an iron trim on
/// diamond armor, which vanilla does not.
///
/// An empty pattern or material yields the empty string: there is no trim
/// sprite to bind, which callers treat as "no trim layer" instead of resolving
/// the missing-texture checkerboard.
pub fn resolve_armor_trim_sprite_id(pattern: &str, material: &str, leggings: bool) -> String {
    let pattern = normalize_token(pattern);
    let material = normalize_token(material);
    if pattern.is_empty() || material.is_empty() {
        return String::new();
    }
    let layer = if leggings { "_leggings" } else { "" };
    format!("minecraft:trims/models/armor/{pattern}{layer}_{material}")
}

/// The canonical atlas key of one `renderTrim` sprite — the form
/// [`RuntimeEntityAppearanceAtlas::texture_uv`] resolves and
/// `composite_sources` is packed under, so the synthesized sprite and the
/// resolver's lookup always name the same entry.
fn armor_trim_sprite_key(pattern: &str, material: &str, leggings: bool) -> String {
    lookup_key(&resolve_armor_trim_sprite_id(pattern, material, leggings))
}

/// `LayerDefinitions.<clinit>` (`fyh` offsets 13-34): `HumanoidArmorLayer` holds
/// two armor models and both carry a `CubeDeformation` — `new fyo(1.0f)` for the
/// outer head/chest/feet model (`fyh` field `b`, `HumanoidArmorModel.a` at
/// offsets 19-32) and `new fyo(0.5f)` for the inner leggings model (field `c`,
/// offsets 53-66).
///
/// `EquipmentSlot.LEGS` is the only slot `gol.b(bsy)` (offsets 0-12) routes to
/// the inner model, so **layer 2 (leggings) is the smaller dilation** — the
/// value this produced before was both inverted and six times too small.
/// `CubeDeformation` inflates every cube in model pixels, one pixel being
/// `1/16` block, which is the unit [`EntityOverlayLayer::inflated`] is carried
/// in: `0.5/16` = 0.03125 for the leggings and `1.0/16` = 0.0625 otherwise.
fn armor_inflation(layer: u8) -> f32 {
    if layer == 2 {
        ARMOR_INFLATE_INNER
    } else {
        ARMOR_INFLATE_OUTER
    }
}

/// Decode the packed `cge.d` `DATA_VARIANT` word into
/// `(shape, slot, body_dye_id, pattern_dye_id)`: `cge.a` packs it as
/// `pattern.r | body_dye << 16 | pattern_dye << 24` where `cge.b.r =
/// shape.c | slot << 8`. `cge.a` has exactly two shapes (0 = `a`,
/// 1 = `b`) and `cge.b` six slots per shape; a word outside that cannot
/// name a pattern and vanilla's `IntFunction` lookup would not resolve it
/// either, so it returns `None`.
fn tropical_fish_variant_parts(packed: u32) -> Option<(u8, u8, u32, u32)> {
    let pattern_word = packed & 0xFFFF;
    let shape = u8::try_from(pattern_word & 0xFF).ok()?;
    let slot = u8::try_from((pattern_word >> 8) & 0xFF).ok()?;
    if shape > 1 || slot > 5 {
        return None;
    }
    Some((shape, slot, (packed >> 16) & 0xFF, packed >> 24))
}

fn dye_srgb_to_rgb(srgb: u32) -> [f32; 3] {
    [
        f32::from((srgb >> 16) as u8) / 255.0,
        f32::from((srgb >> 8) as u8) / 255.0,
        f32::from(srgb as u8) / 255.0,
    ]
}

/// `DyeColor` by metadata id (`cti.a(int)`): the `dyes` facts table is in
/// `DyeColor.<clinit>` declaration order, which is the id order, so the id
/// indexes it directly. `None` when the facts table or the id is unavailable.
fn dye_id_color(id: u32) -> Option<[f32; 3]> {
    let dye = visual_facts::active()?
        .dyes()
        .get(usize::try_from(id).ok()?)?;
    Some(dye_srgb_to_rgb(dye.srgb))
}

/// `DyeColor.getTextureDiffuseColors()`: each channel of the diffuse int over
/// 255. The ints are `dyes` in [`megu_client::visual_facts`]; an unknown dye
/// name keeps the untinted white the tint multiply used before.
fn dye_color(color: &str) -> [f32; 3] {
    let Some(srgb) =
        visual_facts::active().and_then(|facts| facts.dye_srgb(&normalize_token(color)))
    else {
        return [1.0, 1.0, 1.0];
    };
    dye_srgb_to_rgb(srgb)
}

fn extract_base_images(atlas: &VanillaEntityTextureAtlas) -> BTreeMap<String, TexturePixels> {
    let mut paths = BTreeSet::new();
    let mut uv_by_path = BTreeMap::new();
    for entity_type_id in 0..130u16 {
        if let (Some(path), Some(uv)) = (
            entity_texture_path_for_id(entity_type_id),
            atlas.entity_uv(entity_type_id),
        ) {
            paths.insert(path);
            uv_by_path.entry(path).or_insert(uv);
        }
    }
    for &name in ber_palette_names() {
        if let (Some(path), Some(uv)) = (ber_texture_path_for_name(name), atlas.ber_uv(name)) {
            paths.insert(path);
            uv_by_path.entry(path).or_insert(uv);
        }
    }
    paths
        .into_iter()
        .filter_map(|path| {
            uv_by_path
                .get(path)
                .and_then(|uv| extract_rect(atlas, *uv))
                .map(|image| (path.to_owned(), image))
        })
        .collect()
}

fn extract_rect(atlas: &VanillaEntityTextureAtlas, uv: [f32; 4]) -> Option<TexturePixels> {
    let width = atlas.width as usize;
    let height = atlas.height as usize;
    if width == 0 || height == 0 || atlas.rgba.len() != width * height * 4 {
        return None;
    }
    let x0 = (uv[0] * atlas.width as f32).round() as usize;
    let y0 = (uv[1] * atlas.height as f32).round() as usize;
    let x1 = (uv[2] * atlas.width as f32).round() as usize;
    let y1 = (uv[3] * atlas.height as f32).round() as usize;
    if x1 <= x0 || y1 <= y0 || x1 > width || y1 > height {
        return None;
    }
    let w = x1 - x0;
    let h = y1 - y0;
    let row_bytes = w * 4;
    let mut rgba = Vec::with_capacity(row_bytes * h);
    for y in y0..y1 {
        let start = (y * width + x0) * 4;
        rgba.extend_from_slice(&atlas.rgba[start..start + row_bytes]);
    }
    TexturePixels::new(w as u32, h as u32, rgba)
}

/// The composite texture catalog plus the count of entries that fell back
/// to `procedural_texture` — the caller reports that count once so a missing
/// official-extras/atlas-extras load can never pass as a clean catalog.
fn official_composite_catalog(
    extras: &VanillaOfficialExtras,
    atlas_extras: Option<&VanillaAtlasExtras>,
) -> (BTreeMap<String, TexturePixels>, usize) {
    let mut out = BTreeMap::new();
    let mut procedural = 0usize;
    for name in SKIN_NAMES {
        for slim in [false, true] {
            let key = format!(
                "entity/player/{}/{name}.png",
                if slim { "slim" } else { "wide" }
            );
            let image = extras
                .skin_rgba(name, slim)
                .and_then(|image| TexturePixels::new(image.width, image.height, image.rgba.clone()))
                .unwrap_or_else(|| {
                    procedural += 1;
                    procedural_texture(&key)
                });
            out.insert(key, image);
        }
    }
    // The armor layer set is whatever the JAR ships under
    // `textures/models/armor/`, not a fixed material list, so a resource-pack
    // or datapack material reaches the packer with no code change.
    for (material, layer, overlay) in extras.armor_layers() {
        let key = if overlay {
            format!("models/armor/{material}_layer_{layer}_overlay.png")
        } else {
            format!("models/armor/{material}_layer_{layer}.png")
        };
        let image = extras
            .armor_layer_rgba(material, layer, overlay)
            .and_then(|image| TexturePixels::new(image.width, image.height, image.rgba.clone()))
            .unwrap_or_else(|| {
                procedural += 1;
                procedural_texture(&key)
            });
        out.insert(key, image);
    }
    for key in entity_catalog_keys() {
        let canonical = format!("entity/{key}");
        let image = extras
            .entity_variant_rgba(&key)
            .and_then(|image| TexturePixels::new(image.width, image.height, image.rgba.clone()))
            .unwrap_or_else(|| {
                procedural += 1;
                procedural_texture(&canonical)
            });
        out.insert(canonical, image);
    }
    // Painting variant sheets live under `textures/painting/`, outside the
    // `textures/entity/` prefix `VanillaOfficialExtras` decodes. Variant
    // names and `asset_id`s come from the jar's `painting_variant` registry
    // JSON; pixels come from the shared atlas-extras loader (or a
    // deterministic placeholder when no jar is installed).
    for (key, value) in &extras.registries.raw {
        let Some(name) = key
            .strip_prefix("painting_variant/")
            .and_then(|stem| stem.strip_suffix(".json"))
        else {
            continue;
        };
        let asset = value
            .get("asset_id")
            .and_then(|asset| asset.as_str())
            .unwrap_or(name);
        let tex_key = format!(
            "painting/{}.png",
            asset
                .trim()
                .trim_start_matches("minecraft:")
                .to_ascii_lowercase()
                .replace([' ', '-'], "_")
        );
        if out.contains_key(&tex_key) {
            continue;
        }
        let image = atlas_extras
            .and_then(|extras| extras.texture(&tex_key))
            .and_then(|image| TexturePixels::new(image.width, image.height, image.rgba.clone()))
            .unwrap_or_else(|| {
                procedural += 1;
                procedural_texture(&tex_key)
            });
        out.insert(tex_key, image);
    }
    for key in ["misc/enchanted_glint_entity.png", "misc/enchanted_glint_item.png"] {
        out.entry(key.to_owned()).or_insert_with(|| { procedural += 1; procedural_texture(key) });
    }
    let font_key = "font/ascii.png";
    if !out.contains_key(font_key) {
        let img = atlas_extras.and_then(|ex| ex.texture(font_key))
            .and_then(|im| TexturePixels::new(im.width, im.height, im.rgba.clone()))
            .unwrap_or_else(|| { let fa = megu_ui::draw::FontAtlas::builtin(); let mut buf = vec![0u8; 128 * 128 * 4]; let copy = (fa.height as usize).min(48) * 128 * 4; if fa.width == 128 && fa.rgba.len() >= copy { buf[16 * 128 * 4..16 * 128 * 4 + copy].copy_from_slice(&fa.rgba[..copy]); } TexturePixels::new(128, 128, buf).unwrap_or_else(|| procedural_texture(font_key)) });
        out.insert(font_key.to_owned(), img);
    }
    (out, procedural)
}

/// `horse/horse_<coat>.png` catalogue keys for every registered `Variant`
/// entry, in registration order, read from
/// `assets/vanilla_world_facts_1211.json`. The `dark_brown` id names its sheet
/// `horse_darkbrown.png`, so the underscore is dropped the same way
/// [`variant_base_key`] drops it.
///
/// A host with no generated artifact — or one whose `mob_variants` lost the
/// `horse` rows — falls back to [`PINNED_HORSE_COAT_SHEETS`]: the horse renderer
/// binds one of these coats for every horse, so losing the slots would leave a
/// horse on its bare entity sheet.
fn horse_coat_sheets() -> Vec<String> {
    let sheets: Vec<String> = world_facts::active()
        .map(|facts| {
            (0..=MAX_MOB_VARIANT_WIRE_ID)
                .filter_map(|wire_id| facts.mob_variant_name("horse", wire_id))
                .map(|name| format!("horse/horse_{}.png", name.replace('_', "")))
                .collect()
        })
        .unwrap_or_default();
    if sheets.is_empty() {
        return PINNED_HORSE_COAT_SHEETS
            .iter()
            .map(|sheet| (*sheet).to_owned())
            .collect();
    }
    sheets
}

/// The seven `Variant` coat sheets of the pinned 1.21.1 artifact, as catalogue
/// keys — the artifact-less fallback for [`horse_coat_sheets`]. Sheet keys, not
/// coat names: the names are the artifact's registration order.
const PINNED_HORSE_COAT_SHEETS: [&str; 7] = [
    "horse/horse_white.png",
    "horse/horse_creamy.png",
    "horse/horse_chestnut.png",
    "horse/horse_brown.png",
    "horse/horse_black.png",
    "horse/horse_gray.png",
    "horse/horse_darkbrown.png",
];

fn entity_catalog_keys() -> Vec<String> {
    let mut keys = vec![
        "sheep/sheep.png".to_owned(),
        "sheep/sheep_fur.png".to_owned(),
        "creeper/creeper.png".to_owned(),
        "creeper/creeper_armor.png".to_owned(),
        "spider_eyes.png".to_owned(),
        "enderman/enderman_eyes.png".to_owned(),
        "phantom_eyes.png".to_owned(),
        "breeze/breeze_eyes.png".to_owned(),
        "warden/warden_bioluminescent_layer.png".to_owned(),
        "shield_base.png".to_owned(),
        "shield_base_nopattern.png".to_owned(),
        "elytra.png".to_owned(),
        "banner_base.png".to_owned(),
        "shulker/shulker.png".to_owned(),
        "shulker/spark.png".to_owned(),
        // `EndCrystalRenderer`/`EnderDragonRenderer.renderCrystalBeams`
        // (`gkd`/`gke.a`) beam sheet and `GuardianRenderer`'s
        // `entity_cutout_no_cull` beam (`gkx.i`) — dedicated render-type
        // textures the base entity atlas does not carry.
        "end_crystal/end_crystal_beam.png".to_owned(),
        "guardian_beam.png".to_owned(),
    ];
    // `Variant`'s registration order from
    // `assets/vanilla_world_facts_1211.json`: the seven coat sheets
    // `variant_base_key` binds as `entity/horse/horse_<coat>.png`.
    keys.extend(horse_coat_sheets());
    for marking in ["white", "whitefield", "blackdots", "whitedots"] {
        keys.push(format!("horse/horse_markings_{marking}.png"));
    }
    for material in ["leather", "iron", "gold", "diamond"] {
        keys.push(format!("horse/armor/horse_armor_{material}.png"));
    }
    for key in [
        "donkey.png",
        "mule.png",
        "horse_skeleton.png",
        "horse_zombie.png",
    ] {
        keys.push(format!("horse/{key}"));
    }
    let wolf_variants = [
        "", "woods", "ashen", "black", "chestnut", "rusty", "snowy", "spotted", "striped",
    ];
    for variant in wolf_variants {
        let stem = if variant.is_empty() {
            "wolf".to_owned()
        } else {
            format!("wolf_{variant}")
        };
        keys.push(format!("wolf/{stem}.png"));
        keys.push(format!("wolf/{stem}_tame.png"));
        keys.push(format!("wolf/{stem}_angry.png"));
    }
    for key in [
        "wolf/wolf_collar.png",
        "wolf/wolf_armor.png",
        "wolf/wolf_armor_overlay.png",
        "wolf/wolf_armor_crackiness_low.png",
        "wolf/wolf_armor_crackiness_medium.png",
        "wolf/wolf_armor_crackiness_high.png",
    ] {
        keys.push(key.to_owned());
    }
    for key in [
        "all_black",
        "black",
        "british_shorthair",
        "calico",
        "jellie",
        "ocelot",
        "persian",
        "ragdoll",
        "red",
        "siamese",
        "tabby",
        "white",
    ] {
        keys.push(format!("cat/{key}.png"));
    }
    keys.push("cat/cat_collar.png".to_owned());
    for key in [
        "black",
        "brown",
        "caerbannog",
        "gold",
        "salt",
        "toast",
        "white",
        "white_splotched",
    ] {
        keys.push(format!("rabbit/{key}.png"));
    }
    for key in [
        "fox.png",
        "fox_sleep.png",
        "snow_fox.png",
        "snow_fox_sleep.png",
    ] {
        keys.push(format!("fox/{key}"));
    }
    for key in ["cold_frog.png", "temperate_frog.png", "warm_frog.png"] {
        keys.push(format!("frog/{key}"));
    }
    for key in ["blue", "cyan", "gold", "lucy", "wild"] {
        keys.push(format!("axolotl/axolotl_{key}.png"));
    }
    for key in ["blue", "green", "grey", "red_blue", "yellow_blue"] {
        keys.push(format!("parrot/parrot_{key}.png"));
    }
    for key in [
        "panda.png",
        "aggressive_panda.png",
        "brown_panda.png",
        "lazy_panda.png",
        "playful_panda.png",
        "weak_panda.png",
        "worried_panda.png",
    ] {
        keys.push(format!("panda/{key}"));
    }
    for biome in [
        "desert", "jungle", "plains", "savanna", "snow", "swamp", "taiga",
    ] {
        keys.push(format!("villager/type/{biome}.png"));
    }
    for profession in [
        "armorer",
        "butcher",
        "cartographer",
        "cleric",
        "farmer",
        "fisherman",
        "fletcher",
        "leatherworker",
        "librarian",
        "mason",
        "nitwit",
        "shepherd",
        "toolsmith",
        "weaponsmith",
    ] {
        keys.push(format!("villager/profession/{profession}.png"));
    }
    for level in ["stone", "iron", "gold", "diamond", "emerald"] {
        keys.push(format!("villager/profession_level/{level}.png"));
    }
    keys.push("villager/villager.png".to_owned());
    // Dye-parameterised sheets, in `DyeColor` order and keyed relative to
    // `textures/entity/` the way the rest of this catalogue is.
    if let Some(facts) = visual_facts::active() {
        for dye in facts.dyes() {
            for family in ["bed", "shulker"] {
                let Some(stem) = facts.dyed_entity_texture(family, &dye.name) else {
                    continue;
                };
                if let Some(path) = stem.strip_prefix("entity/") {
                    keys.push(format!("{path}.png"));
                }
            }
        }
    }
    for key in [
        "normal.png",
        "normal_left.png",
        "normal_right.png",
        "trapped.png",
        "trapped_left.png",
        "trapped_right.png",
        "ender.png",
        "christmas.png",
        "christmas_left.png",
        "christmas_right.png",
    ] {
        keys.push(format!("chest/{key}"));
    }
    for wood in WOODS {
        keys.push(format!("boat/{wood}.png"));
        keys.push(format!("chest_boat/{wood}.png"));
        keys.push(format!("signs/{wood}.png"));
        keys.push(format!("signs/hanging/{wood}.png"));
    }
    keys.push("boat/pale_oak.png".to_owned());
    keys.push("chest_boat/pale_oak.png".to_owned());
    // `MushroomCowRenderer`'s variant sheet (`glq.a` map): the red sheet is
    // the entity's state-gap default (`state_gap_sheet_member`), so only the
    // brown variant needs a catalog slot.
    keys.push("cow/brown_mooshroom.png".to_owned());
    // `TropicalFishRenderer` (`gna.a`) binds `tropical_{a|b}.png` by the
    // `cge.a` shape and `TropicalFishPatternLayer` (`gpf.a`) one of the six
    // `tropical_{shape}_pattern_{1..6}.png` sheets per shape — the two enum
    // cardinalities (`cge.a` a/b, `cge.b` six slots each) fix the family.
    for shape in ["a", "b"] {
        keys.push(format!("fish/tropical_{shape}.png"));
        for pattern in 1..=6 {
            keys.push(format!("fish/tropical_{shape}_pattern_{pattern}.png"));
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

/// Carrier slots are derived, not listed: every protocol-767 entity whose
/// texture path the extended catalog packs into a composite bin. A path
/// outside the catalog keeps its own direct PNG in the stored zip instead,
/// so its slot is never replaced by pixels that cannot show its texture.
fn dynamic_carrier_slots(composite_sources: &BTreeMap<String, TexturePixels>) -> Vec<CarrierSlot> {
    let mut seen_paths = BTreeSet::new();
    (0..130u16)
        .filter_map(|entity_type_id| {
            let path = entity_texture_path_for_id(entity_type_id)?;
            (composite_sources.contains_key(&canonical_key(path)) && seen_paths.insert(path))
                .then_some(CarrierSlot {
                    entity_type_id,
                    path,
                })
        })
        .collect()
}

/// `minecraft:painting_variant` asset ids in registry order, read from the
/// jar's `data/minecraft/painting_variant/*.json` catalog the extras loader
/// indexes. `BTreeMap` order is the datapack path order, which is the order
/// the synced registry assigns ids for the built-in set.
fn painting_variant_assets(extras: &VanillaOfficialExtras) -> Vec<String> {
    extras
        .registries
        .raw
        .iter()
        .filter_map(|(key, value)| {
            let name = key
                .strip_prefix("painting_variant/")?
                .strip_suffix(".json")?;
            let asset = value
                .get("asset_id")
                .and_then(|asset| asset.as_str())
                .unwrap_or(name);
            Some(
                asset
                    .trim()
                    .trim_start_matches("minecraft:")
                    .to_ascii_lowercase()
                    .replace([' ', '-'], "_"),
            )
        })
        .collect()
}

/// The `armor_trims` palette-permutation inputs, from the install's own data.
///
/// `trim_material/` and `trim_pattern/` come from the jar's
/// `data/minecraft/` catalog in `BTreeMap` order — the datapack path order the
/// synced registries assign ids by, the same rule
/// [`painting_variant_assets`] documents. The sheet and palette *pixels* come
/// from the shared atlas-extras loader, and the material suffix list from the
/// `armor_trims` atlas document's own `paletted_permutations` entry, so a
/// resource pack that adds a trim material ships its palette with no code
/// change. A host with no jar resolves an empty catalog, which stages no trim
/// overlay instead of an invented one.
///
/// Debt: [`VanillaAtlasExtras`] does not expose per-key provenance, so a trim
/// sheet that fell back to that loader's procedural placeholder would be
/// recoloured as-is; its own `notes`/`fallback_count` census is the observable
/// record of that path, and the fix belongs to that loader.
fn armor_trim_catalog(
    extras: &VanillaOfficialExtras,
    atlas_extras: Option<&VanillaAtlasExtras>,
) -> ArmorTrimCatalog {
    let mut catalog = ArmorTrimCatalog::default();
    for (key, value) in &extras.registries.raw {
        if let Some(stem) = key
            .strip_prefix("trim_material/")
            .and_then(|key| key.strip_suffix(".json"))
        {
            let asset_name = value
                .get("asset_name")
                .and_then(|asset| asset.as_str())
                .unwrap_or(stem);
            let overrides = value
                .get("override_armor_materials")
                .and_then(|map| map.as_object())
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(|(armor, name)| {
                            Some((normalize_token(armor), normalize_token(name.as_str()?)))
                        })
                        .collect()
                })
                .unwrap_or_default();
            catalog.materials.push(TrimMaterialEntry {
                asset_name: normalize_token(asset_name),
                overrides,
            });
        } else if let Some(stem) = key
            .strip_prefix("trim_pattern/")
            .and_then(|key| key.strip_suffix(".json"))
        {
            let asset = value
                .get("asset_id")
                .and_then(|asset| asset.as_str())
                .unwrap_or(stem);
            catalog.patterns.push(normalize_token(asset));
        }
    }
    let Some(atlas_extras) = atlas_extras else {
        return catalog;
    };
    let Some(palette) = atlas_extras.trim_palette(ARMOR_TRIM_PALETTE_KEY) else {
        return catalog;
    };
    catalog.palette_key = palette.rgba.clone();
    for material in world_facts::atlas_permutations("armor_trims") {
        if let Some(palette) = atlas_extras.trim_palette(material) {
            catalog
                .palettes
                .insert(normalize_token(material), palette.rgba.clone());
        }
    }
    for pattern in &catalog.patterns {
        for leggings in [false, true] {
            let sheet = atlas_extras.armor_trim(pattern, leggings).and_then(|image| {
                TexturePixels::new(image.width, image.height, image.rgba.clone())
            });
            if let Some(sheet) = sheet {
                catalog.sheets.insert((pattern.clone(), leggings), sheet);
            }
        }
    }
    catalog
}

fn pack_composite_entries(
    entries: &BTreeMap<String, TexturePixels>,
    carrier_count: usize,
) -> Vec<PackedComposite> {
    if entries.is_empty() {
        return Vec::new();
    }
    for &target in COMPOSITE_TARGETS
        .iter()
        .chain(std::iter::once(&usize::MAX))
    {
        let bins = split_composite_entries(entries, target);
        if bins.len() > carrier_count {
            continue;
        }
        let packed: Vec<_> = bins
            .iter()
            .filter_map(|bin| pack_one_composite(bin))
            .collect();
        if packed.len() == bins.len()
            && packed
                .iter()
                .all(|image| image.png.len() <= COMPOSITE_MAX_ENTRY_BYTES)
        {
            return packed;
        }
    }
    split_composite_entries(entries, *COMPOSITE_TARGETS.last().unwrap_or(&400_000))
        .iter()
        .take(carrier_count)
        .filter_map(|bin| pack_one_composite(bin))
        .collect()
}

#[derive(Clone)]
struct CompositeInput {
    key: String,
    image: TexturePixels,
}

fn split_composite_entries(
    entries: &BTreeMap<String, TexturePixels>,
    target_pixels: usize,
) -> Vec<Vec<CompositeInput>> {
    let mut sorted: Vec<_> = entries
        .iter()
        .map(|(key, image)| CompositeInput {
            key: key.clone(),
            image: image.clone(),
        })
        .collect();
    sorted.sort_by(|a, b| {
        b.image
            .area()
            .cmp(&a.image.area())
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut bins: Vec<Vec<CompositeInput>> = Vec::new();
    let mut current = Vec::new();
    let mut current_pixels = 0usize;
    for entry in sorted {
        let area = entry.image.area().max(1);
        if !current.is_empty() && current_pixels.saturating_add(area) > target_pixels {
            bins.push(current);
            current = Vec::new();
            current_pixels = 0;
        }
        current_pixels = current_pixels.saturating_add(area);
        current.push(entry);
    }
    if !current.is_empty() {
        bins.push(current);
    }
    bins
}

fn pack_one_composite(entries: &[CompositeInput]) -> Option<PackedComposite> {
    if entries.is_empty() {
        return None;
    }
    let max_width = entries
        .iter()
        .map(|entry| entry.image.width.saturating_add(2))
        .max()?;
    let width_limit = COMPOSITE_NOMINAL_WIDTH.max(max_width).min(4096);
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| {
        b.image
            .height
            .cmp(&a.image.height)
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut placements = BTreeMap::new();
    let mut positioned = Vec::new();
    let (mut x, mut y, mut shelf, mut used_width) = (0u32, 0u32, 0u32, 0u32);
    for entry in sorted {
        let (w, h) = (entry.image.width, entry.image.height);
        let (cw, ch) = (w.saturating_add(2), h.saturating_add(2));
        if cw > width_limit || h == 0 || w == 0 {
            continue;
        }
        if x + cw > width_limit {
            x = 0;
            y = y.saturating_add(shelf);
            shelf = 0;
        }
        let px = x + 1;
        let py = y + 1;
        positioned.push((entry.key.clone(), entry.image.clone(), px, py));
        placements.insert(
            entry.key,
            CompositePlacement {
                x: px,
                y: py,
                width: w,
                height: h,
            },
        );
        x = x.saturating_add(cw);
        shelf = shelf.max(ch);
        used_width = used_width.max(x);
    }
    if positioned.is_empty() {
        return None;
    }
    let width = used_width.clamp(1, 4096);
    let height = y.saturating_add(shelf).clamp(1, 4096);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for (key, image, px, py) in positioned {
        if py.saturating_add(image.height + 1) > height
            || px.saturating_add(image.width + 1) > width
        {
            placements.remove(&key);
            continue;
        }
        blit_with_gutter(&mut rgba, width, &image, px, py);
    }
    if placements.is_empty() {
        return None;
    }
    let png = encode_png_rgba(width, height, &rgba)?;
    Some(PackedComposite {
        width,
        height,
        placements,
        png,
    })
}

fn blit_with_gutter(dst: &mut [u8], atlas_width: u32, image: &TexturePixels, x: u32, y: u32) {
    for gy in 0..image.height + 2 {
        let sy = gy.saturating_sub(1).min(image.height - 1);
        let dy = y + gy - 1;
        for gx in 0..image.width + 2 {
            let sx = gx.saturating_sub(1).min(image.width - 1);
            let dx = x + gx - 1;
            let src = (sy * image.width + sx) as usize * 4;
            let dst_index = (dy * atlas_width + dx) as usize * 4;
            dst[dst_index..dst_index + 4].copy_from_slice(&image.rgba[src..src + 4]);
        }
    }
}

fn subrect_uv(outer: [f32; 4], width: u32, height: u32, place: &CompositePlacement) -> [f32; 4] {
    let du = outer[2] - outer[0];
    let dv = outer[3] - outer[1];
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    [
        outer[0] + (place.x as f32 / w) * du,
        outer[1] + (place.y as f32 / h) * dv,
        outer[0] + ((place.x + place.width) as f32 / w) * du,
        outer[1] + ((place.y + place.height) as f32 / h) * dv,
    ]
}

fn canonical_key(path: &str) -> String {
    path.trim_start_matches(TEXTURE_PREFIX).to_owned()
}

fn lookup_key(key: &str) -> String {
    let mut key = key
        .trim()
        .trim_start_matches('/')
        .replace('\\', "/")
        .trim_start_matches(TEXTURE_PREFIX)
        .trim_start_matches("textures/")
        // A sprite id (`resolve_armor_trim_sprite_id`'s
        // `minecraft:trims/models/armor/...`, a registry asset id) names the
        // same member as its canonical `textures/`-relative path; the
        // namespace is the prefix, not part of the key.
        .trim_start_matches("minecraft:")
        .to_owned();
    if !key.ends_with(".png") {
        key.push_str(".png");
    }
    if key.starts_with("dynamic/")
        || key.starts_with("entity/")
        || key.starts_with("models/")
        || key.starts_with("misc/")
        || key.starts_with("block/")
        || key.starts_with("item/")
        || key.starts_with("painting/")
        // `trims/` is its own atlas (`armor_trims`), not an `entity/` member:
        // `resolve_armor_trim_sprite_id` emits `trims/models/armor/...` and the
        // sprite is packed under that key.
        || key.starts_with("trims/")
    {
        key
    } else {
        format!("entity/{key}")
    }
}

fn dynamic_skin_key(uuid: [u8; 16]) -> String {
    format!("dynamic/player/{}/skin.png", uuid_hex(uuid))
}

fn dynamic_cape_key(uuid: [u8; 16]) -> String {
    format!("dynamic/player/{}/cape.png", uuid_hex(uuid))
}

fn uuid_hex(uuid: [u8; 16]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(32);
    for byte in uuid {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn normalize_token(value: &str) -> String {
    value
        .trim()
        .trim_start_matches("minecraft:")
        .trim_end_matches(".png")
        .to_ascii_lowercase()
        .replace([' ', '-'], "_")
}

fn fallback_dimensions(key: &str) -> (u32, u32) {
    if key.starts_with("models/armor/")
        || key.contains("/signs/")
        || key == "entity/elytra.png"
        || key.contains("/cape.png")
    {
        (64, 32)
    } else if key.starts_with("entity/boat/") {
        (128, 64)
    } else if key.starts_with("misc/enchanted_glint") {
        (128, 128)
    } else {
        (64, 64)
    }
}

fn procedural_texture(key: &str) -> TexturePixels {
    let (width, height) = fallback_dimensions(key);
    let mut hash = 0x811c9dc5u32;
    for byte in key.bytes() {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    let a = [
        64 + (hash & 0x7f) as u8,
        64 + ((hash >> 8) & 0x7f) as u8,
        64 + ((hash >> 16) & 0x7f) as u8,
        255,
    ];
    let b = [a[0] / 2, a[1] / 2, a[2] / 2, 255];
    let overlayish = key.contains("overlay")
        || key.contains("eyes")
        || key.contains("fur")
        || key.contains("collar")
        || key.contains("markings")
        || key.contains("glint")
        || key.contains("armor");
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let mut pixel = if ((x / 8 + y / 8) & 1) == 0 { a } else { b };
            if overlayish && (x + y).is_multiple_of(3) {
                pixel[3] = 0;
            }
            rgba.extend_from_slice(&pixel);
        }
    }
    TexturePixels {
        width,
        height,
        rgba,
    }
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || rgba.len() != width as usize * height as usize * 4
    {
        return None;
    }
    let row_bytes = width as usize * 4;
    let mut filtered = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in 0..height as usize {
        filtered.push(0);
        let start = row * row_bytes;
        filtered.extend_from_slice(&rgba[start..start + row_bytes]);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &zlib_stored(&filtered));
    write_png_chunk(&mut out, b"IEND", &[]);
    Some(out)
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(kind.len() + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65_535 * 5 + 11);
    out.extend_from_slice(&[0x78, 0x01]);
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0, 0, 0xff, 0xff]);
    } else {
        let count = data.len().div_ceil(65_535);
        for (index, chunk) in data.chunks(65_535).enumerate() {
            out.push(u8::from(index + 1 == count));
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for chunk in data.chunks(5_552) {
        for byte in chunk {
            a = (a + u32::from(*byte)) % MOD;
            b = (b + a) % MOD;
        }
    }
    (b << 16) | a
}

fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    fn w16(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    fn w32(out: &mut Vec<u8>, value: u32) {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, payload) in entries {
        let local_offset = out.len() as u32;
        let crc = crc32_ieee(payload);
        let len = payload.len() as u32;
        let name_len = name.len() as u16;
        w32(&mut out, 0x0403_4b50);
        w16(&mut out, 20);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w32(&mut out, crc);
        w32(&mut out, len);
        w32(&mut out, len);
        w16(&mut out, name_len);
        w16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(payload);

        w32(&mut central, 0x0201_4b50);
        w16(&mut central, 20);
        w16(&mut central, 20);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w32(&mut central, crc);
        w32(&mut central, len);
        w32(&mut central, len);
        w16(&mut central, name_len);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w16(&mut central, 0);
        w32(&mut central, 0);
        w32(&mut central, local_offset);
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    w32(&mut out, 0x0605_4b50);
    w16(&mut out, 0);
    w16(&mut out, 0);
    w16(&mut out, entries.len() as u16);
    w16(&mut out, entries.len() as u16);
    w32(&mut out, central_size);
    w32(&mut out, central_offset);
    w16(&mut out, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(megu_vanilla_data)]
    use megu_core::json::JsonValue;

    /// `VillagerProfessionLayer.LEVEL_LOCATIONS` as the 1.21.1 bytecode fills
    /// it (`gpg.<clinit>` -> `gpg.a(Int2ObjectOpenHashMap)`): novice `stone`,
    /// apprentice `iron`, journeyman `gold`, **expert `emerald`**, **master
    /// `diamond`**. The old order had expert/master swapped, which painted the
    /// master badge on an expert and vice versa; the level is clamped to
    /// `1..=LEVEL_LOCATIONS.size()`, exactly like `Mth.clamp` upstream.
    #[test]
    fn villager_level_badges_follow_level_locations_bytecode_order() {
        assert_eq!(
            [1, 2, 3, 4, 5].map(villager_level_badge),
            ["stone", "iron", "gold", "emerald", "diamond"],
            "level 4 is the emerald expert badge, level 5 the diamond master badge"
        );
        // `Mth.clamp(level, 1, size())`: out-of-range levels take the end badge.
        assert_eq!(villager_level_badge(0), "stone");
        assert_eq!(villager_level_badge(u8::MAX), "diamond");
    }

    /// The horse coat catalogue is the artifact's `Variant` order, not a
    /// retyped list: seven coats, with `dark_brown` flattened to `darkbrown`
    /// the way `variant_base_key` joins the sheet.
    #[test]
    fn horse_coat_sheets_come_from_the_variant_registry() {
        let coats = horse_coat_sheets();
        assert_eq!(
            coats,
            PINNED_HORSE_COAT_SHEETS.map(str::to_owned).to_vec(),
            "horse coats follow Variant registration order"
        );
        let keys = entity_catalog_keys();
        for coat in coats {
            assert!(
                keys.contains(&coat),
                "horse coat {coat} needs a catalog slot"
            );
        }
    }

    /// `VanillaOfficialExtras` with a two-entry `painting_variant` registry
    /// catalog — enough to pin the wire-id -> asset-id -> sheet-path chain
    /// without a client jar.
    #[cfg(megu_vanilla_data)]
    fn painting_extras() -> VanillaOfficialExtras {
        let mut extras = VanillaOfficialExtras::default();
        for (key, asset) in [
            ("painting_variant/alban.json", "minecraft:alban"),
            ("painting_variant/kebab.json", "minecraft:kebab"),
        ] {
            extras.registries.raw.insert(
                key.to_owned(),
                JsonValue::Object(vec![(
                    "asset_id".to_owned(),
                    JsonValue::String(asset.to_owned()),
                )]),
            );
        }
        extras
    }

    /// A wire `PaintingVariant` id indexes the synced registry; the resolved
    /// name must select that variant's own `textures/painting/<asset>.png`
    /// sheet instead of collapsing every painting onto `kebab.png`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn painting_variant_resolves_its_own_sheet() {
        let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
        let extras = painting_extras();
        let atlas = RuntimeEntityAppearanceAtlas::new_with_atlas_extras(&base, &extras, None);
        assert_eq!(atlas.painting_variant_name(0), Some("alban"));
        assert_eq!(atlas.painting_variant_name(1), Some("kebab"));
        assert_eq!(atlas.painting_variant_name(2), None);
        assert_eq!(atlas.painting_variant_name(-1), None);

        let alban = EntityAppearanceQuery {
            entity_name: Some("minecraft:painting"),
            variant: atlas.painting_variant_name(0),
            ..EntityAppearanceQuery::default()
        };
        assert_eq!(
            variant_base_key(&alban, "painting").as_deref(),
            Some("painting/alban.png")
        );
        let kebab = EntityAppearanceQuery {
            entity_name: Some("minecraft:painting"),
            variant: atlas.painting_variant_name(1),
            ..EntityAppearanceQuery::default()
        };
        assert_eq!(
            variant_base_key(&kebab, "painting").as_deref(),
            Some("painting/kebab.png")
        );
        let alban_layers = atlas.resolve_entity(&alban);
        let kebab_layers = atlas.resolve_entity(&kebab);
        assert!(alban_layers.base_uv.is_some());
        assert_ne!(
            alban_layers.base_uv, kebab_layers.base_uv,
            "distinct painting variants must not share one sheet rectangle"
        );
    }

    /// `MushroomCowRenderer.getTextureLocation` (`glq.a`) picks the sheet
    /// from `MushroomCow.DATA_TYPE` (`cfr.cc`, String at index 17): `"brown"`
    /// selects `brown_mooshroom.png`, everything else — including the
    /// `cfr.a.a` SynchedEntityData default `"red"` — keeps `red_mooshroom.png`.
    #[test]
    fn mooshroom_variant_selects_the_renderer_texture() {
        let brown = EntityAppearanceQuery {
            entity_name: Some("minecraft:mooshroom"),
            variant_text: Some("brown".to_owned()),
            ..EntityAppearanceQuery::default()
        };
        assert_eq!(
            variant_base_key(&brown, "mooshroom").as_deref(),
            Some("entity/cow/brown_mooshroom.png")
        );
        for absent in [None, Some("red".to_owned()), Some("unexpected".to_owned())] {
            let query = EntityAppearanceQuery {
                entity_name: Some("minecraft:mooshroom"),
                variant_text: absent,
                ..EntityAppearanceQuery::default()
            };
            assert_eq!(
                variant_base_key(&query, "mooshroom").as_deref(),
                Some("entity/cow/red_mooshroom.png")
            );
        }
    }

    /// The packed `cge.d` `DATA_VARIANT` word decodes exactly like
    /// `cge.s`/`cge.t`/`cge.b.a`: pattern id in the low 16 bits
    /// (`shape.c | slot << 8`), body dye at bits 16..=23, pattern dye at
    /// bits 24..=31. `betty` is `cge.d(cge.b.k, cti.o, cti.a)` — shape `b`,
    /// slot 4, dyes 14 and 0.
    #[test]
    fn tropical_fish_variant_word_decodes_shape_slot_and_dyes() {
        assert_eq!(tropical_fish_variant_parts(918_529), Some((1, 4, 14, 0)));
        // Shape `a`, slot 0, both dyes white — the `DATA_VARIANT` zero
        // default decodes to the `kob` pattern on `tropical_a.png`.
        assert_eq!(tropical_fish_variant_parts(0), Some((0, 0, 0, 0)));
        // Shape and slot are bounded by the `cge.a`/`cge.b` enums.
        assert_eq!(tropical_fish_variant_parts(2), None);
        assert_eq!(tropical_fish_variant_parts(6 << 8), None);
    }

    /// `TropicalFishRenderer` (`gna`) + `TropicalFishPatternLayer` (`gpf`)
    /// through the production resolver: the packed variant selects the `b`
    /// base sheet, the body-dye model tint and the slot's pattern overlay
    /// tinted by the pattern dye.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn tropical_fish_resolve_entity_selects_variant_sheet_tint_and_pattern() {
        let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
        let atlas = RuntimeEntityAppearanceAtlas::new(&base, &VanillaOfficialExtras::default());
        let query = EntityAppearanceQuery {
            entity_name: Some("minecraft:tropical_fish"),
            entity_type_id: Some(110),
            tropical_fish_variant: Some(918_529),
            ..EntityAppearanceQuery::default()
        };
        let layers = atlas.resolve_entity(&query);
        assert_eq!(
            layers.base_uv,
            atlas.texture_uv("entity/fish/tropical_b.png"),
            "shape `b` must bind tropical_b.png, not the registered tropical_a.png"
        );
        assert_eq!(layers.base_tint, dye_id_color(14));
        let pattern = layers
            .overlays
            .iter()
            .find(|layer| layer.kind == EntityOverlayKind::TropicalFishPattern)
            .expect("the packed variant must stage the pattern layer");
        assert_eq!(
            Some(pattern.uv),
            atlas.texture_uv("entity/fish/tropical_b_pattern_5.png")
        );
        assert_eq!(pattern.tint, dye_id_color(0).unwrap());
        assert!(!pattern.emissive);

        // No variant word: the registered `tropical_a.png` base, no dye,
        // no pattern layer.
        let plain = atlas.resolve_entity(&EntityAppearanceQuery {
            entity_name: Some("minecraft:tropical_fish"),
            entity_type_id: Some(110),
            ..EntityAppearanceQuery::default()
        });
        assert_eq!(
            plain.base_uv,
            atlas.texture_uv("entity/fish/tropical_a.png")
        );
        assert_eq!(plain.base_tint, None);
        assert!(plain
            .overlays
            .iter()
            .all(|layer| layer.kind != EntityOverlayKind::TropicalFishPattern));
    }

    /// `armor_trims.json` re-emits each base texture once per palette, so the
    /// sprite id is the *base* name plus the material suffix: the leggings
    /// marker sits inside the base (`coast_leggings`), never between base and
    /// material, and a raw item id or texture path normalises to the same key.
    /// [`RuntimeEntityAppearanceAtlas::texture_uv`]'s fast path answers a
    /// direct map hit without normalizing, which is only the same answer when
    /// `lookup_key` is idempotent on the canonical keys `resolve_entity` emits
    /// (`dynamic_skin_key`, the layer paths, `models/armor/...`). The map never
    /// holds a non-canonical key, so a hit implies idempotence; these pin the
    /// idempotence itself, not just the shortcut.
    #[test]
    fn lookup_key_is_idempotent_on_canonical_keys() {
        for key in [
            "entity/zombie/zombie.png",
            "entity/player/wide/steve.png",
            "entity/villager/profession_level/gold.png",
            "models/armor/iron_layer_1.png",
            "block/stone.png",
        ] {
            assert_eq!(
                lookup_key(key),
                key,
                "canonical key {key} must normalize to itself"
            );
        }
        // The aliases the API still accepts keep normalizing.
        assert_eq!(
            lookup_key("textures/entity/zombie/zombie"),
            "entity/zombie/zombie.png"
        );
        assert_eq!(
            lookup_key(" entity/zombie/zombie "),
            "entity/zombie/zombie.png"
        );
        assert_eq!(lookup_key("zombie/zombie"), "entity/zombie/zombie.png");
    }

    #[test]
    fn armor_trim_sprite_id_appends_the_palette_after_the_pattern() {
        assert_eq!(
            resolve_armor_trim_sprite_id("minecraft:coast", "minecraft:quartz", false),
            "minecraft:trims/models/armor/coast_quartz"
        );
        assert_eq!(
            resolve_armor_trim_sprite_id("coast", "quartz", true),
            "minecraft:trims/models/armor/coast_leggings_quartz"
        );
        // Normalisation is shared with the rest of the module, so a texture
        // path and a registry id resolve to the same atlas key.
        assert_eq!(
            resolve_armor_trim_sprite_id("coast.png", "iron_darker.png", false),
            resolve_armor_trim_sprite_id("minecraft:coast", "minecraft:iron_darker", false)
        );
        // No pattern or no material means no trim sprite to bind.
        assert!(resolve_armor_trim_sprite_id("", "iron", false).is_empty());
        assert!(resolve_armor_trim_sprite_id("coast", "", false).is_empty());
        assert!(resolve_armor_trim_sprite_id("  ", " ", true).is_empty());
    }

    /// A trim material that matches the worn armor material reads the
    /// `_darker` palette: `trim_material/iron.json` declares
    /// `"override_armor_materials": {"minecraft:iron": "iron_darker"}`, so the
    /// resolved asset name — not the bare material id — decides the sprite.
    /// The darker key must stay distinct from the plain one, or iron-on-iron
    /// silently reuses the brighter palette.
    #[test]
    fn armor_trim_sprite_id_uses_the_darker_palette_for_same_material_trims() {
        let plain = resolve_armor_trim_sprite_id("coast", "iron", false);
        let darker = resolve_armor_trim_sprite_id("coast", "iron_darker", false);
        assert_eq!(darker, "minecraft:trims/models/armor/coast_iron_darker");
        assert_ne!(plain, darker);
        // `_darker` also applies to the leggings model, after `_leggings`.
        assert_eq!(
            resolve_armor_trim_sprite_id("raiser", "netherite_darker", true),
            "minecraft:trims/models/armor/raiser_leggings_netherite_darker"
        );
    }

    /// `LayerDefinitions.<clinit>` (`fyh` offsets 13-34): the outer armor model
    /// carries `CubeDeformation(1.0f)` and the leggings model
    /// `CubeDeformation(0.5f)`, in model pixels of `1/16` block. The leggings
    /// dilation is the *smaller* of the two (`gol.b(bsy)` makes `LEGS` the inner
    /// model), which is what the pre-fix 0.06/0.08 pair had inverted.
    #[test]
    fn armor_layer_inflation_matches_the_vanilla_cube_deformation() {
        assert_eq!(armor_inflation(1), 1.0 / 16.0);
        assert_eq!(armor_inflation(2), 0.5 / 16.0);
        assert_eq!(armor_inflation(1), ARMOR_INFLATE_OUTER);
        assert_eq!(armor_inflation(2), ARMOR_INFLATE_INNER);
        assert!(armor_inflation(2) < armor_inflation(1));
        assert_eq!(armor_inflation(1), 0.0625);
        assert_eq!(armor_inflation(2), 0.03125);
    }

    // -----------------------------------------------------------------------
    // `HumanoidArmorLayer.renderTrim`
    // -----------------------------------------------------------------------

    /// The graphics artifact the `armor_trims` palette list comes from,
    /// installed the way production installs it
    /// (`VanillaRuntimeAssets::load_runtime_assets` walks the same `assets/`).
    /// Idempotent — whoever asks first wins.
    #[cfg(megu_vanilla_data)]
    fn install_graphics_facts() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets");
        megu_client::visual_facts::install_from_assets_dir(&assets)
            .expect("assets/vanilla_graphics_facts_1211.json must be generated");
    }

    /// A synthetic client JAR carrying the two things the trim pipeline reads
    /// from the install:
    ///
    /// * `textures/models/armor/<material>_layer_<n>.png` — the armor sheets
    ///   `armor_asset` resolves a worn piece against (and the sprite source the
    ///   trim layer overrides the material of).
    /// * `data/minecraft/trim_pattern|trim_material/*.json` — the two registries
    ///   the holder ids index. `BTreeMap` path order is the id order, so
    ///   patterns are `coast` = 0, `sentry` = 1 and materials
    ///   `diamond` = 0, `gold` = 1, `iron` = 2.
    #[cfg(megu_vanilla_data)]
    fn trim_test_extras() -> VanillaOfficialExtras {
        let solid = |rgba: [u8; 4]| {
            let mut pixels = Vec::with_capacity(64 * 32 * 4);
            for _ in 0..64 * 32 {
                pixels.extend_from_slice(&rgba);
            }
            encode_png_rgba(64, 32, &pixels).expect("armor sheet encodes")
        };
        let diamond = solid([120, 220, 230, 255]);
        let gold = solid([230, 190, 60, 255]);
        let pattern =
            |asset_id: &str| format!(r#"{{"asset_id":"minecraft:{asset_id}"}}"#).into_bytes();
        let material = |asset_name: &str, override_key: Option<&str>, overridden: &str| {
            match override_key {
                Some(armor) => format!(
                    r#"{{"asset_name":"{asset_name}","override_armor_materials":{{"minecraft:{armor}":"{overridden}"}}}}"#
                ),
                None => format!(r#"{{"asset_name":"{asset_name}"}}"#),
            }
            .into_bytes()
        };
        let coast = pattern("coast");
        let sentry = pattern("sentry");
        let diamond_material = material("diamond", None, "");
        let gold_material = material("gold", None, "");
        let iron_material = material("iron", Some("iron"), "iron_darker");
        let jar = build_stored_zip(&[
            (
                "assets/minecraft/textures/models/armor/diamond_layer_1.png",
                diamond.as_slice(),
            ),
            (
                "assets/minecraft/textures/models/armor/gold_layer_2.png",
                gold.as_slice(),
            ),
            ("data/minecraft/trim_pattern/coast.json", coast.as_slice()),
            ("data/minecraft/trim_pattern/sentry.json", sentry.as_slice()),
            (
                "data/minecraft/trim_material/diamond.json",
                diamond_material.as_slice(),
            ),
            (
                "data/minecraft/trim_material/gold.json",
                gold_material.as_slice(),
            ),
            (
                "data/minecraft/trim_material/iron.json",
                iron_material.as_slice(),
            ),
        ]);
        static NEXT_JAR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "megu-armor-trim-{}-{}.jar",
            std::process::id(),
            NEXT_JAR.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::write(&path, jar).expect("trim fixture jar written");
        let extras = VanillaOfficialExtras::load(Some(&path), None, "17");
        let _ = std::fs::remove_file(&path);
        extras
    }

    /// `true` for the four `renderTrim` layer kinds.
    #[cfg(megu_vanilla_data)]
    fn is_armor_trim_overlay(kind: EntityOverlayKind) -> bool {
        matches!(
            kind,
            EntityOverlayKind::ArmorTrimHead
                | EntityOverlayKind::ArmorTrimChest
                | EntityOverlayKind::ArmorTrimLegs
                | EntityOverlayKind::ArmorTrimFeet
        )
    }

    #[cfg(megu_vanilla_data)]
    fn trimmed_equipment() -> (EntityEquipmentSlots, EntityArmorTrims) {
        (
            EntityEquipmentSlots {
                head: Some(EquipmentItem::new("minecraft:diamond_helmet")),
                legs: Some(EquipmentItem::new("minecraft:golden_leggings")),
                ..Default::default()
            },
            EntityArmorTrims {
                head: Some(ArmorTrim {
                    material: 0,
                    pattern: 0,
                }),
                legs: Some(ArmorTrim {
                    material: 1,
                    pattern: 1,
                }),
                ..Default::default()
            },
        )
    }

    /// The `minecraft:trim` component carries **registry ids**, so the sprite a
    /// piece paints is the id pair resolved through the two trim registries —
    /// and the material half also passes through the worn armor's
    /// `override_armor_materials` entry. A wearer mixing patterns and materials
    /// across slots must resolve a different pair per slot; a single dedup'd
    /// "the trim sheet" would paint one pattern on every trimmed piece.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn armor_trim_facts_resolve_per_slot_through_the_trim_registries() {
        let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
        let atlas = RuntimeEntityAppearanceAtlas::new(&base, &trim_test_extras());

        let coast_diamond = ArmorTrim {
            material: 0,
            pattern: 0,
        };
        let sentry_gold = ArmorTrim {
            material: 1,
            pattern: 1,
        };
        let iron_coast = ArmorTrim {
            material: 2,
            pattern: 0,
        };

        // Registry ids follow the datapack path order the synced registries use.
        assert_eq!(
            atlas.armor_trim_facts(&coast_diamond, "diamond"),
            Some(("coast".to_owned(), "diamond".to_owned())),
            "coast (pattern 0) in diamond (material 0)"
        );
        assert_eq!(
            atlas.armor_trim_facts(&sentry_gold, "gold"),
            Some(("sentry".to_owned(), "gold".to_owned())),
            "sentry (pattern 1) in gold (material 1) — the leggings of the same wearer"
        );
        // `trim_material/iron.json` overrides the iron armor material, so an
        // iron trim on iron armor reads the darker palette — and the same trim
        // on diamond armor does not.
        assert_eq!(
            atlas
                .armor_trim_facts(&iron_coast, "iron")
                .map(|(_, material)| material),
            Some("iron_darker".to_owned())
        );
        assert_eq!(
            atlas
                .armor_trim_facts(&iron_coast, "diamond")
                .map(|(_, material)| material),
            Some("iron".to_owned())
        );
        // An id the registry does not hold resolves nothing.
        let unknown = ArmorTrim {
            material: 7,
            pattern: 0,
        };
        let negative = ArmorTrim {
            material: -1,
            pattern: 0,
        };
        assert_eq!(atlas.armor_trim_facts(&unknown, "diamond"), None);
        assert_eq!(atlas.armor_trim_facts(&negative, "diamond"), None);

        // The atlas key the packed sprite and the resolver both name.
        assert_eq!(
            armor_trim_sprite_key("coast", "diamond", false),
            "trims/models/armor/coast_diamond.png"
        );
        assert_eq!(
            armor_trim_sprite_key("sentry", "gold", true),
            "trims/models/armor/sentry_leggings_gold.png"
        );
    }

    /// End to end: two different trims on one wearer stage two overlays, each
    /// with its own sprite and on its own slot's model.
    ///
    /// Red-on-old: before the trim lane existed these quads were drawn by the
    /// **base entity row** with the wearer's skin texture — the armor-trim skin
    /// bleed — and the resolved sprite never reached a draw at all.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn mixed_trims_stage_one_overlay_per_trimmed_slot() {
        install_graphics_facts();
        let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
        let extras = trim_test_extras();
        let atlas_extras = VanillaAtlasExtras::fallback();
        let mut atlas = RuntimeEntityAppearanceAtlas::new_with_atlas_extras(
            &base,
            &extras,
            Some(&atlas_extras),
        );
        let (equipment, trims) = trimmed_equipment();
        let query = EntityAppearanceQuery {
            entity_name: Some("minecraft:zombie"),
            equipment: equipment.clone(),
            armor_trims: trims,
            ..EntityAppearanceQuery::default()
        };

        // The sprite is synthesized on first wear, so nothing stages before it
        // exists — that is the soft skip, not a skin-coloured shell.
        assert!(
            atlas
                .resolve_entity(&query)
                .overlays
                .iter()
                .all(|layer| !is_armor_trim_overlay(layer.kind)),
            "no trim sprite is packed yet"
        );

        let revision = atlas.revision();
        assert_eq!(
            atlas.stage_worn_armor_trims(&equipment, &trims),
            2,
            "one staged sprite per trimmed piece"
        );
        assert_eq!(
            atlas.revision(),
            revision,
            "staging alone does not re-pack the atlas"
        );
        assert_eq!(
            atlas.flush_armor_trims(),
            2,
            "one re-pack materializes the whole worn set"
        );
        assert!(
            atlas.revision() > revision,
            "the re-pack re-uploads the atlas"
        );

        let layers = atlas.resolve_entity(&query);
        let trim_kinds: Vec<EntityOverlayKind> = layers
            .overlays
            .iter()
            .filter(|layer| is_armor_trim_overlay(layer.kind))
            .map(|layer| layer.kind)
            .collect();
        assert_eq!(
            trim_kinds,
            vec![
                EntityOverlayKind::ArmorTrimHead,
                EntityOverlayKind::ArmorTrimLegs
            ],
            "one overlay per trimmed piece, each on its own slot's model"
        );
        let head = layers
            .overlays
            .iter()
            .find(|layer| layer.kind == EntityOverlayKind::ArmorTrimHead)
            .expect("helmet trim");
        assert_eq!(
            Some(head.uv),
            atlas.texture_uv("minecraft:trims/models/armor/coast_diamond"),
            "the helmet binds its own coast/diamond sprite"
        );
        let legs = layers
            .overlays
            .iter()
            .find(|layer| layer.kind == EntityOverlayKind::ArmorTrimLegs)
            .expect("leggings trim");
        assert_eq!(
            Some(legs.uv),
            atlas.texture_uv("minecraft:trims/models/armor/sentry_leggings_gold"),
            "the leggings bind the layer-2 model's sentry/gold sprite"
        );
        assert_ne!(head.uv, legs.uv, "two patterns, two sprites");
        // The sprite is already the trim colour: vanilla writes no vertex
        // colour on `renderTrim`.
        assert_eq!(head.tint, [1.0; 3]);
        assert_eq!(legs.tint, [1.0; 3]);

        // The worn set is already packed, so a refresh is free.
        assert_eq!(atlas.stage_worn_armor_trims(&equipment, &trims), 0);
        assert_eq!(atlas.flush_armor_trims(), 0);
        assert_eq!(atlas.revision(), revision + 1);
    }

    /// A trim whose palette permutation cannot run stages **nothing** — the
    /// piece keeps its armor layer instead of painting a skin-coloured or
    /// placeholder shell where the trim belongs.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn a_trim_with_no_sprite_soft_skips_instead_of_painting_the_skin() {
        let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
        let extras = trim_test_extras();
        // No atlas extras: the install carries no `trims/` sheets or palettes.
        let mut atlas = RuntimeEntityAppearanceAtlas::new(&base, &extras);
        let (equipment, trims) = trimmed_equipment();
        let query = EntityAppearanceQuery {
            entity_name: Some("minecraft:zombie"),
            equipment: equipment.clone(),
            armor_trims: trims,
            ..EntityAppearanceQuery::default()
        };
        assert!(!atlas.armor_trims.can_synthesize());
        assert_eq!(atlas.stage_worn_armor_trims(&equipment, &trims), 0);
        assert_eq!(atlas.flush_armor_trims(), 0);

        let layers = atlas.resolve_entity(&query);
        assert!(
            layers
                .overlays
                .iter()
                .all(|layer| !is_armor_trim_overlay(layer.kind)),
            "an unsynthesizable trim stages no overlay"
        );
        assert!(
            layers
                .overlays
                .iter()
                .any(|layer| layer.kind == EntityOverlayKind::ArmorLayer1),
            "the helmet still paints its armor sheet"
        );
    }

    /// An untrimmed wearer stages no trim overlay and materializes nothing:
    /// `HumanoidArmorLayer.renderTrim` only runs for a stack carrying
    /// `minecraft:trim`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn untrimmed_armor_stages_no_trim_overlay() {
        install_graphics_facts();
        let base = load_vanilla_entity_atlas_from_jar_bytes(&[], &[]);
        let extras = trim_test_extras();
        let atlas_extras = VanillaAtlasExtras::fallback();
        let mut atlas = RuntimeEntityAppearanceAtlas::new_with_atlas_extras(
            &base,
            &extras,
            Some(&atlas_extras),
        );
        let (equipment, _) = trimmed_equipment();
        let trims = EntityArmorTrims::default();
        assert!(trims.is_empty());
        assert_eq!(atlas.stage_worn_armor_trims(&equipment, &trims), 0);
        assert_eq!(atlas.flush_armor_trims(), 0);
        let revision = atlas.revision();
        let layers = atlas.resolve_entity(&EntityAppearanceQuery {
            entity_name: Some("minecraft:zombie"),
            equipment,
            armor_trims: trims,
            ..EntityAppearanceQuery::default()
        });
        assert!(layers.overlays.iter().all(|l| !is_armor_trim_overlay(l.kind)), "no trim facts, no trim draw");
        assert_eq!(atlas.revision(), revision, "the atlas was never touched");
        assert_eq!(atlas.materialized_armor_trims, 0);
    }
}
