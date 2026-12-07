// SPDX-License-Identifier: LGPL-3.0-or-later
//! Bounded, typed protocol-767 item-component values for untrusted creative stacks.
//!
//! Component values have no length prefix in a vanilla slot. This API accepts
//! already-separated `RawComponent` values and validates every supported shape.
//! A peer's *whole* slot still needs structural decoding before these values
//! can be passed to the sanitizer.

use std::collections::HashSet;

use crate::codec::{ItemStack, RawComponent};
use crate::data_v767::{V767_COMPONENTS, V767_ITEMS};
use crate::wire::{BlockPos, ProtoError, WireReader, WireWriter};

/// Default per-component wire budget.
///
/// Vanilla has no per-component cap at all — `DataComponentPatch` writes
/// `VarInt type id` followed by the value and only the frame is bounded — so
/// this is a Megu allocation guard. It is therefore only the budget for
/// components whose own vanilla shape stays under it; [`component_byte_limit`]
/// is the per-component authority, and the book components get the budget their
/// 100-page vanilla shape needs.
pub const MAX_COMPONENT_BYTES: usize = 4_096;
pub const MAX_STACK_COMPONENTS_BYTES: usize = 8_192;
pub const MAX_LIST_ENTRIES: usize = 64;
/// Vanilla `ItemContainerContents.MAX_SIZE`, compiled into the
/// `minecraft:container` stream codec as `ByteBufCodecs.list(256)`.
pub const MAX_CONTAINER_SLOTS: usize = 256;
/// Vanilla `ItemLore.MAX_LINES`, compiled into the `minecraft:lore` stream
/// codec as `ByteBufCodecs.list(256)`.
pub const MAX_LORE_LINES: usize = 256;
pub const MAX_CONTAINER_DEPTH: usize = 1;
const MAX_NBT_DEPTH: usize = 32;

/// Vanilla `WritableBookContent.MAX_PAGES` — `cya.c = 100` in the pinned 1.21.1
/// server jar (`javap -p -constants`), reached through three owners that all
/// agree: the record's canonical constructor
/// (`Got N pages, but maximum is 100`), the JSON codec
/// (`h.sizeLimitedListOf(100)`) and the stream codec `cya.f`
/// (`ByteBufCodecs.list(100)`, `sipush 1024 / bipush 100` in `cya.<clinit>`).
///
/// `WrittenBookContent` (`cyb`) carries no page constant and its stream codec
/// takes the uncapped `ByteBufCodecs.list()` factory, so 100 is also the bound a
/// written book can actually reach: its only vanilla producer is a writable
/// book, which cannot hold more.
pub const MAX_BOOK_PAGES: usize = 100;

/// Vanilla `WritableBookContent` page edit length — `cya.b = 1024`, applied by
/// both `Codec.string(0, 1024)` and `ByteBufCodecs.stringUtf8(1024)`.
pub const MAX_WRITABLE_BOOK_PAGE_CHARS: usize = 1024;

/// Vanilla `WrittenBookContent.MAX_TITLE_LENGTH` — `cyb.d = 32`, applied by
/// `arl.a(yv.b(32))` in the stream codec `cyb.j` and by
/// `Codec.string(0, 32)` in `cyb.i`.
pub const MAX_WRITTEN_BOOK_TITLE_CHARS: usize = 32;

/// Vanilla `WrittenBookContent` author is a bare `ByteBufCodecs.STRING_UTF8`
/// (`cyb.j`'s `yv.l`) with no length cap, so this is the Megu allocation bound
/// for that unbounded vanilla field; a vanilla author is a player name.
pub const MAX_WRITTEN_BOOK_AUTHOR_CHARS: usize = 128;

/// Bytes one `Filterable<String>` of at most `chars` UTF-16 units can occupy on
/// the wire: the VarInt length prefix (5 bytes worst case) plus the
/// four-bytes-per-unit ceiling [`WireReader::read_string`] admits before it
/// checks the UTF-16 unit count.
const fn filterable_string_wire_bytes(chars: usize) -> usize {
    5 + chars * 4
}

/// Wire budget for one `minecraft:writable_book_content`: vanilla writes
/// `ByteBufCodecs.list(100)` of `Filterable<String>(1024)` and has no other
/// bound, so a full vanilla book is roughly 820 KiB — twenty times
/// [`MAX_COMPONENT_BYTES`]. This is why the component needs its own budget: a
/// shared 4 KiB cap rejects every vanilla book above four pages.
pub const fn writable_book_byte_limit() -> usize {
    5 + MAX_BOOK_PAGES * (filterable_string_wire_bytes(MAX_WRITABLE_BOOK_PAGE_CHARS) + 1)
}

/// Wire budget for one `minecraft:written_book_content`: a
/// `Filterable<String>(32)` title, the author string, a generation VarInt, the
/// `Filterable<Component>` pages and the `resolved` flag. Each page text is a
/// component NBT payload, which this tree walks one at a time under
/// [`MAX_COMPONENT_BYTES`] (`read_text`), so one page costs at most two of those
/// plus its filtered flag.
pub const fn written_book_byte_limit() -> usize {
    5 + filterable_string_wire_bytes(MAX_WRITTEN_BOOK_TITLE_CHARS)
        + 1
        + filterable_string_wire_bytes(MAX_WRITTEN_BOOK_AUTHOR_CHARS)
        + 5
        + 5
        + MAX_BOOK_PAGES * (2 * MAX_COMPONENT_BYTES + 1)
        + 1
}

/// Per-component budget dispatch.
///
/// The default arm is a *known narrowing* for the list-shaped components whose
/// vanilla codecs are uncapped: `lore` is `ByteBufCodecs.list(256)`, `container`
/// `list(256)`, `charged_projectiles`/`bundle_contents` a bare `list()`, and the
/// enchantment, tag, profile-property and block-state families have no vanilla
/// entry cap at all. A value of those shapes larger than [`MAX_COMPONENT_BYTES`]
/// is rejected here where vanilla would accept it. Deriving a budget for each of
/// them from its own codec is tracked debt (PSA-C1 §8): do it per shape, not by
/// re-broadening the shared guard.
fn name_byte_limit(name: &str) -> usize {
    match name {
        "minecraft:writable_book_content" => writable_book_byte_limit(),
        "minecraft:written_book_content" => written_book_byte_limit(),
        _ => MAX_COMPONENT_BYTES,
    }
}

/// Largest payload this tree accepts for one component of `type_id`.
///
/// Vanilla bounds a component only by the frame, so every limit is a Megu
/// allocation guard derived from that component's own vanilla shape: the
/// generic [`MAX_COMPONENT_BYTES`] for fixed-size and small-list components, and
/// the book page budget for the two book components, whose vanilla shapes are
/// 100 pages of up to 1024 characters each.
pub fn component_byte_limit(type_id: u32) -> usize {
    V767_COMPONENTS
        .get(type_id as usize)
        .map_or(MAX_COMPONENT_BYTES, |name| name_byte_limit(name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enchantment {
    pub id: u32,
    pub level: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PotionEffect {
    pub id: u32,
    pub amplifier: u32,
    /// Effect duration in ticks; `-1` is Vanilla `MobEffectInstance.INFINITE_DURATION`.
    pub duration: i32,
    pub ambient: bool,
    pub show_particles: bool,
    pub show_icon: bool,
    pub hidden: Option<Box<PotionEffectDetails>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PotionEffectDetails {
    pub amplifier: u32,
    /// Effect duration in ticks; `-1` is Vanilla `MobEffectInstance.INFINITE_DURATION`.
    pub duration: i32,
    pub ambient: bool,
    pub show_particles: bool,
    pub show_icon: bool,
    pub hidden: Option<Box<PotionEffectDetails>>,
}

/// Vanilla 1.21.1 `PotionContents` (`cwu`), the 3-field record
/// `(Optional<Holder<Potion>>, Optional<Integer>, List<MobEffectInstance>)`.
/// There is no fourth field: `cwu.c` is a 3-component composite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PotionContents {
    pub potion: Option<u32>,
    pub custom_color: Option<u32>,
    pub effects: Vec<PotionEffect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FireworkExplosion {
    pub shape: u8,
    pub colors: Vec<u32>,
    pub fade_colors: Vec<u32>,
    pub trail: bool,
    pub twinkle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BannerPatternKind {
    Registry(u32),
    Inline {
        asset_id: String,
        translation_key: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BannerPattern {
    pub pattern: BannerPatternKind,
    pub color: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: Option<String>,
    pub uuid: Option<[u8; 16]>,
    pub properties: Vec<ProfileProperty>,
}

/// Vanilla 1.21.1 `Instrument` (`cui`): the 3-field record
/// `(Holder<SoundEvent> sound, int useDuration, float range)`. `cui.b` is the
/// direct codec and `cui.d = ByteBufCodecs.holder(INSTRUMENT, cui.b)`, so the
/// component value is a registry id or an inline 3-field record — there is no
/// `description` and no `fixedRange` in Instrument itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Instrument {
    Registry(u32),
    Inline {
        sound: Holder<SoundEvent>,
        use_duration: u32,
        range: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdSet {
    Tag(String),
    Ids(Vec<u32>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockPropertyValue {
    Exact(String),
    /// Vanilla `StatePropertiesPredicate.RangedMatcher` (`eb$d`) is
    /// `(Optional<String> min, Optional<String> max)`: each bound carries its
    /// own presence BOOL, so a one-sided or open range is legal wire data.
    Range {
        min: Option<String>,
        max: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockProperty {
    pub name: String,
    pub value: BlockPropertyValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockPredicate {
    pub blocks: Option<IdSet>,
    pub properties: Option<Vec<BlockProperty>>,
    pub nbt: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttributeModifier {
    pub attribute: u32,
    pub id: String,
    pub amount: f64,
    pub operation: u8,
    pub slot: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FoodEffect {
    /// Vanilla `FoodProperties.Effect` (`cpr$b`) is
    /// `(MobEffectInstance, float probability)`; the instance is the full
    /// effect id plus amplifier/duration/flags/hidden chain, not a bare id.
    pub effect: PotionEffect,
    pub probability: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Food {
    pub nutrition: u32,
    pub saturation: f32,
    pub can_always_eat: bool,
    pub seconds_to_eat: f32,
    /// Vanilla keeps this as `Optional<ItemStack>`: `cpr.b` wraps
    /// `ItemStack.OPTIONAL_STREAM_CODEC` in `ByteBufCodecs.optional()`, so the
    /// wire form is a presence BOOL followed by the stack.
    pub converts_to: Option<ItemStack>,
    pub effects: Vec<FoodEffect>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolRule {
    pub blocks: IdSet,
    pub speed: Option<f32>,
    pub correct_drop_for_blocks: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub rules: Vec<ToolRule>,
    pub default_mining_speed: f32,
    pub damage_per_block: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookPage {
    pub text: String,
    pub filtered: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenPage {
    pub text: Vec<u8>,
    pub filtered: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenBook {
    pub title: String,
    pub filtered_title: Option<String>,
    pub author: String,
    pub generation: u8,
    pub pages: Vec<WrittenPage>,
    pub resolved: bool,
}

/// The protocol's `ID or inline value` holder uses zero for inline data and
/// `id + 1` for the zero-based registry `id` — the encoding of Vanilla
/// `ByteBufCodecs.holder(registry, directCodec)`.
#[derive(Clone, Debug, PartialEq)]
pub enum Holder<T> {
    Registry(u32),
    Inline(T),
}

/// Vanilla 1.21.1 `TrimMaterial` (`cwy`), the 5-field record
/// `(String assetName, Holder<Item> ingredient, float itemModelIndex,
/// Map<Holder<ArmorMaterial>, String> overrideArmorMaterials, Component
/// description)`. `cwy.b` composes `STRING_UTF8`, `holderRegistry(ITEM)`,
/// `FLOAT`, `map(IntFunction, holderRegistry(ARMOR_MATERIAL), STRING_UTF8)` and
/// the component codec, so an override entry is a registry id plus a string.
#[derive(Clone, Debug, PartialEq)]
pub struct TrimMaterial {
    pub asset_name: String,
    pub ingredient: u32,
    pub item_model_index: f32,
    pub overrides: Vec<(u32, String)>,
    pub description: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrimPattern {
    pub asset_id: String,
    pub template: u32,
    pub description: Vec<u8>,
    pub decal: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trim {
    pub material: Holder<TrimMaterial>,
    pub pattern: Holder<TrimPattern>,
    pub show_in_tooltip: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundEvent {
    pub name: String,
    pub fixed_range: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JukeboxSong {
    pub sound: Holder<SoundEvent>,
    pub description: Vec<u8>,
    pub duration: f32,
    pub comparator_output: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JukeboxSongRef {
    Name(String),
    Holder(Holder<JukeboxSong>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct JukeboxPlayable {
    pub song: JukeboxSongRef,
    pub show_in_tooltip: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LodestoneTracker {
    pub position: Option<(String, BlockPos)>,
    pub tracked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BeeData {
    pub nbt: Vec<u8>,
    pub ticks_in_hive: u32,
    pub min_ticks_in_hive: u32,
}

/// All 57 Vanilla 1.21.1 `minecraft:data_component_type` entries.
/// Text is sanitized anonymous NBT; other NBT spans are structurally bounded.
#[derive(Clone, Debug, PartialEq)]
pub enum VerifiedComponent {
    CustomData(Vec<u8>),
    MaxStackSize(u32),
    MaxDamage(u32),
    CustomName(Vec<u8>),
    ItemName(Vec<u8>),
    Lore(Vec<Vec<u8>>),
    Rarity(u8),
    Enchantments {
        entries: Vec<Enchantment>,
        show_in_tooltip: bool,
    },
    StoredEnchantments {
        entries: Vec<Enchantment>,
        show_in_tooltip: bool,
    },
    CanPlaceOn {
        predicates: Vec<BlockPredicate>,
        show_in_tooltip: bool,
    },
    CanBreak {
        predicates: Vec<BlockPredicate>,
        show_in_tooltip: bool,
    },
    AttributeModifiers {
        entries: Vec<AttributeModifier>,
        show_in_tooltip: bool,
    },
    CustomModelData(i32),
    EnchantmentGlintOverride(bool),
    Unbreakable(bool),
    Damage(u32),
    RepairCost(u32),
    DyedColor {
        rgb: u32,
        show_in_tooltip: bool,
    },
    MapColor(u32),
    MapId(i32),
    MapDecorations(Vec<u8>),
    MapPostProcessing(u8),
    ChargedProjectiles(Vec<ItemStack>),
    BundleContents(Vec<ItemStack>),
    BaseColor(u8),
    Food(Food),
    Tool(Tool),
    PotionContents(PotionContents),
    SuspiciousStewEffects(Vec<(u32, u32)>),
    OminousBottleAmplifier(u32),
    Fireworks {
        flight_duration: u32,
        explosions: Vec<FireworkExplosion>,
    },
    FireworkExplosion(FireworkExplosion),
    BannerPatterns(Vec<BannerPattern>),
    HideAdditionalTooltip,
    HideTooltip,
    CreativeSlotLock,
    IntangibleProjectile(Vec<u8>),
    FireResistant,
    Instrument(Instrument),
    BlockState(Vec<(String, String)>),
    Profile(Profile),
    Container(Vec<ItemStack>),
    WritableBookContent(Vec<BookPage>),
    WrittenBookContent(WrittenBook),
    Trim(Trim),
    DebugStickState(Vec<u8>),
    EntityData(Vec<u8>),
    BucketEntityData(Vec<u8>),
    BlockEntityData(Vec<u8>),
    JukeboxPlayable(JukeboxPlayable),
    Recipes(Vec<u8>),
    LodestoneTracker(LodestoneTracker),
    NoteBlockSound(String),
    PotDecorations(Vec<u32>),
    Bees(Vec<BeeData>),
    Lock(Vec<u8>),
    ContainerLoot(Vec<u8>),
}

/// Sanitized, byte-exact encodable component patch with explicit drop counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SanitizedComponents {
    pub components: Vec<RawComponent>,
    /// Component entries whose `type_id` is outside this build's typed set —
    /// modded or newer-pack data components. The raw `(type_id, payload)` is
    /// retained verbatim so a modded stack round-trips instead of silently
    /// losing those entries.
    ///
    /// Wire boundary: a component value has no length prefix in a Vanilla
    /// slot, so an entry is only present here when the caller could already
    /// delimit its payload (the codec's registry-known `skip_component_value`
    /// shape or a caller-framed value). A component id the registry cannot
    /// name at all still fails the whole slot decode upstream rather than
    /// desynchronizing the patch — preservation is best-effort, not a claim
    /// that arbitrary unknown wire ids are skippable.
    pub preserved_unknown: Vec<RawComponent>,
    pub kept: usize,
    /// Entries outside the typed set. Kept as the historical telemetry
    /// counter; `preserved_unknown` holds the raw copies of the ones the
    /// budgets admitted.
    pub dropped_unknown: usize,
    pub dropped_oversized: usize,
    pub dropped_invalid: usize,
}

fn invalid(what: &'static str) -> ProtoError {
    ProtoError::Malformed(what)
}

fn bound(value: usize, max: usize) -> Result<(), ProtoError> {
    if value > max {
        Err(ProtoError::LengthOutOfBounds { length: value, max })
    } else {
        Ok(())
    }
}

/// Vanilla `MobEffectInstance.INFINITE_DURATION` (`brz.a = -1`): the
/// `MobEffectInstance$Details` stream codec (`brz$b.b`) encodes `duration`
/// as a signed `ByteBufCodecs.VAR_INT`, where `-1` denotes infinite duration.
const INFINITE_EFFECT_DURATION: i32 = -1;

fn positive_id(r: &mut WireReader<'_>) -> Result<u32, ProtoError> {
    let n = r.read_varint()?;
    u32::try_from(n).map_err(|_| invalid("negative component integer"))
}

fn read_effect_duration(r: &mut WireReader<'_>) -> Result<i32, ProtoError> {
    let n = r.read_varint()?;
    if n < INFINITE_EFFECT_DURATION {
        return Err(invalid("effect duration below -1"));
    }
    Ok(n)
}

fn effect_duration_size(duration: i32) -> Result<usize, ProtoError> {
    if duration < INFINITE_EFFECT_DURATION {
        return Err(invalid("effect duration below -1"));
    }
    Ok(crate::wire::varint_len(duration))
}

fn read_string(r: &mut WireReader<'_>) -> Result<String, ProtoError> {
    r.read_string(MAX_COMPONENT_BYTES)
}

fn read_list<T>(
    r: &mut WireReader<'_>,
    mut read: impl FnMut(&mut WireReader<'_>) -> Result<T, ProtoError>,
) -> Result<Vec<T>, ProtoError> {
    let count = r.read_count(MAX_LIST_ENTRIES)?;
    (0..count).map(|_| read(r)).collect()
}

fn put_list<T>(w: &mut WireWriter, list: &[T], mut write: impl FnMut(&mut WireWriter, &T)) {
    w.write_varint(list.len() as i32);
    for entry in list {
        write(w, entry);
    }
}

fn read_enchantments(r: &mut WireReader<'_>) -> Result<(Vec<Enchantment>, bool), ProtoError> {
    let entries = read_list(r, |r| {
        let id = positive_id(r)?;
        let level = positive_id(r)?;
        if level == 0 || level > 255 {
            return Err(invalid("enchantment level outside 1..=255"));
        }
        Ok(Enchantment { id, level })
    })?;
    Ok((entries, r.read_bool()?))
}

fn write_enchantments(w: &mut WireWriter, entries: &[Enchantment], tooltip: bool) {
    put_list(w, entries, |w, e| {
        w.write_varint(e.id as i32);
        w.write_varint(e.level as i32);
    });
    w.write_bool(tooltip);
}

fn read_effect_details(
    r: &mut WireReader<'_>,
    depth: usize,
) -> Result<PotionEffectDetails, ProtoError> {
    if depth >= 16 {
        return Err(invalid("potion effect nesting exceeds 16"));
    }
    let amplifier = positive_id(r)?;
    let duration = read_effect_duration(r)?;
    let ambient = r.read_bool()?;
    let show_particles = r.read_bool()?;
    let show_icon = r.read_bool()?;
    let hidden = if r.read_bool()? {
        Some(Box::new(read_effect_details(r, depth + 1)?))
    } else {
        None
    };
    Ok(PotionEffectDetails {
        amplifier,
        duration,
        ambient,
        show_particles,
        show_icon,
        hidden,
    })
}

fn write_effect_details(w: &mut WireWriter, details: &PotionEffectDetails) {
    w.write_varint(details.amplifier as i32);
    w.write_varint(details.duration);
    w.write_bool(details.ambient);
    w.write_bool(details.show_particles);
    w.write_bool(details.show_icon);
    w.write_bool(details.hidden.is_some());
    if let Some(hidden) = &details.hidden {
        write_effect_details(w, hidden);
    }
}

/// The flat [`PotionEffect`] view as the `brz$b` details record that follows
/// the effect id in a Vanilla `MobEffectInstance`.
fn effect_details(effect: &PotionEffect) -> PotionEffectDetails {
    PotionEffectDetails {
        amplifier: effect.amplifier,
        duration: effect.duration,
        ambient: effect.ambient,
        show_particles: effect.show_particles,
        show_icon: effect.show_icon,
        hidden: effect.hidden.clone(),
    }
}

/// Vanilla `MobEffectInstance` (`brz.e`): the effect holder id followed by the
/// amplifier/duration/flags/hidden chain. Both `minecraft:potion_contents` and
/// `minecraft:food` effects carry the full instance, not a bare id.
fn read_mob_effect(r: &mut WireReader<'_>) -> Result<PotionEffect, ProtoError> {
    let id = positive_id(r)?;
    let details = read_effect_details(r, 0)?;
    Ok(PotionEffect {
        id,
        amplifier: details.amplifier,
        duration: details.duration,
        ambient: details.ambient,
        show_particles: details.show_particles,
        show_icon: details.show_icon,
        hidden: details.hidden,
    })
}

fn write_mob_effect(w: &mut WireWriter, effect: &PotionEffect) {
    w.write_varint(effect.id as i32);
    write_effect_details(w, &effect_details(effect));
}

fn mob_effect_size(effect: &PotionEffect) -> Result<usize, ProtoError> {
    let mut size = integer_size(effect.id)?;
    add_size(
        &mut size,
        effect_details_size(&effect_details(effect))?,
        MAX_COMPONENT_BYTES,
    )?;
    Ok(size)
}

fn read_explosion(r: &mut WireReader<'_>) -> Result<FireworkExplosion, ProtoError> {
    let shape = positive_id(r)?;
    if shape > 4 {
        return Err(invalid("invalid firework explosion shape"));
    }
    let colors = read_list(r, |r| r.read_u32())?;
    let fade_colors = read_list(r, |r| r.read_u32())?;
    let trail = r.read_bool()?;
    let twinkle = r.read_bool()?;
    Ok(FireworkExplosion {
        shape: shape as u8,
        colors,
        fade_colors,
        trail,
        twinkle,
    })
}

fn write_explosion(w: &mut WireWriter, explosion: &FireworkExplosion) {
    w.write_varint(i32::from(explosion.shape));
    put_list(w, &explosion.colors, |w, color| w.write_u32(*color));
    put_list(w, &explosion.fade_colors, |w, color| w.write_u32(*color));
    w.write_bool(explosion.trail);
    w.write_bool(explosion.twinkle);
}

fn read_instrument(r: &mut WireReader<'_>) -> Result<Instrument, ProtoError> {
    match read_holder_tag(r)? {
        Some(id) => Ok(Instrument::Registry(id)),
        None => Ok(Instrument::Inline {
            sound: read_holder(r, read_sound_event)?,
            use_duration: positive_id(r)?,
            // `yv.i` is FLOAT; the inline record's `range` is the last field and
            // there is no trailing description.
            range: finite_nonnegative(r.read_f32()?)?,
        }),
    }
}

fn write_instrument(w: &mut WireWriter, instrument: &Instrument) {
    match instrument {
        Instrument::Registry(id) => write_holder_tag(w, Some(*id)),
        Instrument::Inline {
            sound,
            use_duration,
            range,
        } => {
            write_holder_tag(w, None);
            write_holder(w, sound, write_sound_event);
            w.write_varint(*use_duration as i32);
            w.write_f32(*range);
        }
    }
}

fn read_enum(r: &mut WireReader<'_>, max: u32) -> Result<u8, ProtoError> {
    let value = positive_id(r)?;
    if value > max {
        return Err(invalid("component enum out of range"));
    }
    Ok(value as u8)
}

fn finite_nonnegative(value: f32) -> Result<f32, ProtoError> {
    if !value.is_finite() || value < 0.0 {
        return Err(invalid("invalid component float"));
    }
    Ok(value)
}

fn probability(value: f32) -> Result<f32, ProtoError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(invalid("invalid effect probability"));
    }
    Ok(value)
}

fn valid_identifier(value: &str) -> bool {
    let mut parts = value.split(':');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    if parts.next().is_some() || first.is_empty() {
        return false;
    }
    let (namespace, path) = if let Some(path) = second {
        (Some(first), path)
    } else {
        (None, first)
    };
    !path.is_empty()
        && namespace.is_none_or(|name| {
            name.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
        })
        && path
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-/".contains(&c))
}

fn read_identifier(r: &mut WireReader<'_>) -> Result<String, ProtoError> {
    let id = read_string(r)?;
    if !valid_identifier(&id) {
        return Err(invalid("invalid component identifier"));
    }
    Ok(id)
}

fn read_book_string(r: &mut WireReader<'_>, max: usize) -> Result<String, ProtoError> {
    let value = r.read_string(max)?;
    validate_book_string(&value, max)?;
    Ok(value)
}

fn validate_book_string(value: &str, max: usize) -> Result<(), ProtoError> {
    bound(value.len(), MAX_COMPONENT_BYTES)?;
    bound(value.encode_utf16().count(), max)?;
    if value
        .chars()
        .any(|c| (c.is_control() && c != '\n' && c != '\t') || c == '\u{7f}')
    {
        return Err(invalid("disallowed control in book text"));
    }
    Ok(())
}

// Validate non-text NBT without allocating a recursive value tree. The 32-level
// limit and the 64-element cap apply at every nested list and compound.
fn validate_nbt_payload(r: &mut WireReader<'_>, tag: u8, depth: usize) -> Result<(), ProtoError> {
    if depth > MAX_NBT_DEPTH {
        return Err(invalid("component NBT depth exceeds 32"));
    }
    match tag {
        1 => {
            r.take(1)?;
        }
        2 => {
            r.take(2)?;
        }
        3 | 5 => {
            r.take(4)?;
        }
        4 | 6 => {
            r.take(8)?;
        }
        7 | 11 | 12 => {
            let len = r.read_i32()?;
            if len < 0 {
                return Err(invalid("negative NBT array length"));
            }
            let width = if tag == 7 {
                1
            } else if tag == 11 {
                4
            } else {
                8
            };
            bound(len as usize, MAX_LIST_ENTRIES)?;
            r.take(len as usize * width)?;
        }
        8 => {
            nbt_string(r)?;
        }
        9 => {
            let child_tag = r.read_u8()?;
            let len = r.read_i32()?;
            if len < 0 || (child_tag == 0 && len != 0) {
                return Err(invalid("invalid NBT list"));
            }
            bound(len as usize, MAX_LIST_ENTRIES)?;
            if child_tag > 12 {
                return Err(invalid("invalid NBT element tag"));
            }
            for _ in 0..len {
                validate_nbt_payload(r, child_tag, depth + 1)?;
            }
        }
        10 => {
            let mut fields = HashSet::new();
            loop {
                let child_tag = r.read_u8()?;
                if child_tag == 0 {
                    break;
                }
                bound(fields.len() + 1, MAX_LIST_ENTRIES)?;
                let name = nbt_string(r)?;
                if !fields.insert(name) {
                    return Err(invalid("duplicate NBT key"));
                }
                validate_nbt_payload(r, child_tag, depth + 1)?;
            }
        }
        _ => return Err(invalid("invalid NBT component tag")),
    }
    Ok(())
}

fn read_opaque_nbt(r: &mut WireReader<'_>, root: u8) -> Result<Vec<u8>, ProtoError> {
    // Restrict the reader itself so a single component cannot consume an
    // oversized NBT payload before the final length check.
    let remaining = r.rest();
    let mut bounded = WireReader::new(&remaining[..remaining.len().min(MAX_COMPONENT_BYTES)]);
    let tag = bounded.read_u8()?;
    if tag != root {
        return Err(invalid("unexpected NBT component root"));
    }
    validate_nbt_payload(&mut bounded, tag, 0)?;
    let bytes = bounded.position();
    r.take(bytes)?;
    Ok(remaining[..bytes].to_vec())
}

fn read_optional_opaque_nbt(r: &mut WireReader<'_>) -> Result<Option<Vec<u8>>, ProtoError> {
    if r.read_bool()? {
        read_opaque_nbt(r, 10).map(Some)
    } else {
        Ok(None)
    }
}

fn validate_opaque_nbt(bytes: &[u8], root: u8) -> Result<usize, ProtoError> {
    bound(bytes.len(), MAX_COMPONENT_BYTES)?;
    let mut r = WireReader::new(bytes);
    read_opaque_nbt(&mut r, root)?;
    r.finish()?;
    Ok(bytes.len())
}

fn validate_text_root(bytes: &[u8]) -> Result<usize, ProtoError> {
    bound(bytes.len(), MAX_COMPONENT_BYTES)?;
    let mut r = WireReader::new(bytes);
    read_text_root(&mut r)?;
    r.finish()?;
    Ok(bytes.len())
}

/// Vanilla 1.21.1 `minecraft:map_decorations` value shape.
///
/// The vanilla owner is `MapDecorations.CODEC`, obfuscated
/// `Codec.unboundedMap(Codec.STRING, MapDecorations.Entry.CODEC)`, so the wire
/// value is one anonymous `TAG_Compound` whose keys are decoration ids and
/// whose values are entry compounds. `MapDecorations.Entry.CODEC` is the
/// `RecordCodecBuilder` group
/// `Codec.fieldOf("type")`, `Codec.DOUBLE.fieldOf("x")`,
/// `Codec.DOUBLE.fieldOf("z")`, `Codec.FLOAT.fieldOf("rotation")`: all four
/// fields are required and a record codec ignores extra keys.
///
/// `type` resolves through `MapDecorationType.CODEC` =
/// `BuiltInRegistries.MAP_DECORATION_TYPE.holderByNameCodec()`, which reads a
/// resource-location string and nothing else — `NbtOps.getStringValue` has no
/// coercion, so a non-`TAG_String` `type` is undecodable in vanilla. The three
/// numbers resolve through `Codec.DOUBLE`/`Codec.FLOAT`, whose `read` is
/// `ops.getNumberValue(..).map(Number::doubleValue|floatValue)`; vanilla
/// `NbtOps.getNumberValue` succeeds for every `NumericTag`, so
/// `TAG_Byte`/`Short`/`Int`/`Long`/`Float`/`Double` all decode (with Java's
/// numeric conversion). Rejecting the narrower numeric tags here would narrow
/// a predicate vanilla accepts, and the value kept is the verbatim payload, so
/// this accepts them.
///
/// Deliberately not validated: whether a `type` id exists in the map-decoration
/// registry. That registry's data path is the generated world-facts artifact,
/// not a `proto` input, so id resolution stays with the registry-owning layer;
/// this owns the NBT shape and the byte bounds only. Not rejecting it here is
/// debt, recorded in the lane report rather than hidden as an approximation.
fn validate_map_decorations(bytes: &[u8]) -> Result<usize, ProtoError> {
    let size = validate_opaque_nbt(bytes, 10)?;
    let mut r = WireReader::new(bytes);
    if r.read_u8()? != 10 {
        return Err(invalid("unexpected NBT component root"));
    }
    loop {
        let tag = r.read_u8()?;
        if tag == 0 {
            break;
        }
        // Decoration id: the vanilla map key codec is `Codec.STRING`.
        nbt_string(&mut r)?;
        if tag != 10 {
            return Err(invalid("map decoration is not a compound"));
        }
        validate_map_decoration_entry(&mut r)?;
    }
    r.finish()?;
    Ok(size)
}

/// Validate one `MapDecorations.Entry` compound body (the caller consumed the
/// entry's tag byte and key). Compound-level shape, bounds and duplicate keys
/// were already rejected by [`validate_opaque_nbt`], so the field flags below
/// cannot be set twice for one entry.
fn validate_map_decoration_entry(r: &mut WireReader<'_>) -> Result<(), ProtoError> {
    let mut type_seen = false;
    let mut x_seen = false;
    let mut z_seen = false;
    let mut rotation_seen = false;
    loop {
        let tag = r.read_u8()?;
        if tag == 0 {
            break;
        }
        let name = nbt_string(r)?;
        match name.as_str() {
            "type" => {
                // `holderByNameCodec()` reads a string only.
                if tag != 8 {
                    return Err(invalid("map decoration type is not a string"));
                }
                type_seen = true;
            }
            "x" | "z" | "rotation" => {
                // 1..=6 is exactly the `NumericTag` set `NbtOps` coerces.
                if !(1..=6).contains(&tag) {
                    return Err(invalid("map decoration coordinate is not numeric"));
                }
                match name.as_str() {
                    "x" => x_seen = true,
                    "z" => z_seen = true,
                    _ => rotation_seen = true,
                }
            }
            _ => {}
        }
        // Skip the field value (already shape-checked by the first pass).
        validate_nbt_payload(r, tag, 1)?;
    }
    if !(type_seen && x_seen && z_seen && rotation_seen) {
        return Err(invalid("map decoration is missing a required field"));
    }
    Ok(())
}

fn read_map_decorations(r: &mut WireReader<'_>) -> Result<Vec<u8>, ProtoError> {
    let nbt = read_opaque_nbt(r, 10)?;
    validate_map_decorations(&nbt)?;
    Ok(nbt)
}

fn read_id_set(r: &mut WireReader<'_>) -> Result<IdSet, ProtoError> {
    let count = positive_id(r)?;
    if count == 0 {
        Ok(IdSet::Tag(read_identifier(r)?))
    } else {
        bound(count as usize - 1, MAX_LIST_ENTRIES)?;
        Ok(IdSet::Ids(
            (1..count)
                .map(|_| positive_id(r))
                .collect::<Result<_, _>>()?,
        ))
    }
}

fn write_id_set(w: &mut WireWriter, blocks: &IdSet) {
    match blocks {
        IdSet::Tag(name) => {
            w.write_varint(0);
            w.write_string(name);
        }
        IdSet::Ids(ids) => {
            w.write_varint(ids.len() as i32 + 1);
            for id in ids {
                w.write_varint(*id as i32);
            }
        }
    }
}

fn read_block_predicate(r: &mut WireReader<'_>) -> Result<BlockPredicate, ProtoError> {
    let blocks = if r.read_bool()? {
        Some(read_id_set(r)?)
    } else {
        None
    };
    let properties = if r.read_bool()? {
        Some(read_list(r, |r| {
            let name = read_string(r)?;
            let value = if r.read_bool()? {
                BlockPropertyValue::Exact(read_string(r)?)
            } else {
                BlockPropertyValue::Range {
                    min: read_optional_string(r)?,
                    max: read_optional_string(r)?,
                }
            };
            Ok(BlockProperty { name, value })
        })?)
    } else {
        None
    };
    // Vanilla wraps `NbtPredicate` in `ByteBufCodecs.optional()`: a presence
    // BOOL followed by the compound, not a `0x00` sentinel.
    let nbt = read_optional_opaque_nbt(r)?;
    Ok(BlockPredicate {
        blocks,
        properties,
        nbt,
    })
}

fn read_optional_string(r: &mut WireReader<'_>) -> Result<Option<String>, ProtoError> {
    if r.read_bool()? {
        Ok(Some(read_string(r)?))
    } else {
        Ok(None)
    }
}

fn write_optional_string(w: &mut WireWriter, value: Option<&String>) {
    w.write_bool(value.is_some());
    if let Some(value) = value {
        w.write_string(value);
    }
}

fn write_block_predicate(w: &mut WireWriter, value: &BlockPredicate) {
    w.write_bool(value.blocks.is_some());
    if let Some(blocks) = &value.blocks {
        write_id_set(w, blocks);
    }
    w.write_bool(value.properties.is_some());
    if let Some(properties) = &value.properties {
        put_list(w, properties, |w, property| {
            w.write_string(&property.name);
            match &property.value {
                BlockPropertyValue::Exact(value) => {
                    w.write_bool(true);
                    w.write_string(value);
                }
                BlockPropertyValue::Range { min, max } => {
                    w.write_bool(false);
                    write_optional_string(w, min.as_ref());
                    write_optional_string(w, max.as_ref());
                }
            }
        });
    }
    w.write_bool(value.nbt.is_some());
    if let Some(nbt) = &value.nbt {
        w.raw(nbt);
    }
}

/// An anonymous text-component root (`TAG_String`, `TAG_List`, `TAG_Compound`)
/// keeping the bytes verbatim: the three roots a text component serializes to.
fn read_text_root(r: &mut WireReader<'_>) -> Result<Vec<u8>, ProtoError> {
    let root = *r.rest().first().ok_or(ProtoError::UnexpectedEof {
        needed: 1,
        remaining: 0,
    })?;
    if !(8..=10).contains(&root) {
        return Err(invalid("invalid text component root tag"));
    }
    read_opaque_nbt(r, root)
}

/// `VarInt` holder tag of Vanilla `ByteBufCodecs.holder(registry, direct)`:
/// zero means inline data, `id + 1` means the zero-based registry `id`.
fn read_holder_tag(r: &mut WireReader<'_>) -> Result<Option<u32>, ProtoError> {
    let tag = positive_id(r)?;
    if tag == 0 {
        Ok(None)
    } else {
        Ok(Some(tag - 1))
    }
}

fn write_holder_tag(w: &mut WireWriter, registry: Option<u32>) {
    match registry {
        // `id + 1` cannot exceed `i32::MAX` because every writer path goes
        // through `holder_registry_size`, which rejects that bound.
        Some(id) => w.write_varint((id + 1) as i32),
        None => w.write_varint(0),
    }
}

/// `VarInt(id + 1)` size, shared by the encoder and its pre-flight check.
fn holder_registry_size(id: u32) -> Result<usize, ProtoError> {
    integer_size(
        id.checked_add(1)
            .ok_or_else(|| invalid("holder id overflow"))?,
    )
}

fn read_holder<T>(
    r: &mut WireReader<'_>,
    read_inline: impl FnOnce(&mut WireReader<'_>) -> Result<T, ProtoError>,
) -> Result<Holder<T>, ProtoError> {
    match read_holder_tag(r)? {
        Some(id) => Ok(Holder::Registry(id)),
        None => Ok(Holder::Inline(read_inline(r)?)),
    }
}

fn write_holder<T>(
    w: &mut WireWriter,
    value: &Holder<T>,
    write_inline: impl FnOnce(&mut WireWriter, &T),
) {
    match value {
        Holder::Registry(id) => write_holder_tag(w, Some(*id)),
        Holder::Inline(value) => {
            write_holder_tag(w, None);
            write_inline(w, value);
        }
    }
}

fn read_trim_material(r: &mut WireReader<'_>) -> Result<TrimMaterial, ProtoError> {
    Ok(TrimMaterial {
        // `STRING_UTF8` on the wire; kept to identifier syntax because the
        // value is the client's trim-asset texture key. The restriction is a
        // deliberate hardening of an untrusted creative-stack input, not a
        // claim about Vanilla's accepted byte set.
        asset_name: read_identifier(r)?,
        ingredient: positive_id(r)?,
        item_model_index: r.read_f32()?,
        overrides: read_list(r, |r| Ok((positive_id(r)?, read_string(r)?)))?,
        description: read_text(r)?,
    })
}

fn write_trim_material(w: &mut WireWriter, material: &TrimMaterial) {
    w.write_string(&material.asset_name);
    w.write_varint(material.ingredient as i32);
    w.write_f32(material.item_model_index);
    put_list(w, &material.overrides, |w, (id, asset)| {
        w.write_varint(*id as i32);
        w.write_string(asset);
    });
    w.raw(&material.description);
}

fn read_trim_pattern(r: &mut WireReader<'_>) -> Result<TrimPattern, ProtoError> {
    Ok(TrimPattern {
        asset_id: read_identifier(r)?,
        template: positive_id(r)?,
        description: read_text(r)?,
        decal: r.read_bool()?,
    })
}

fn write_trim_pattern(w: &mut WireWriter, pattern: &TrimPattern) {
    w.write_string(&pattern.asset_id);
    w.write_varint(pattern.template as i32);
    w.raw(&pattern.description);
    w.write_bool(pattern.decal);
}

fn read_sound_event(r: &mut WireReader<'_>) -> Result<SoundEvent, ProtoError> {
    let name = read_identifier(r)?;
    let fixed_range = if r.read_bool()? {
        Some(finite_nonnegative(r.read_f32()?)?)
    } else {
        None
    };
    Ok(SoundEvent { name, fixed_range })
}

fn write_sound_event(w: &mut WireWriter, sound: &SoundEvent) {
    w.write_string(&sound.name);
    w.write_bool(sound.fixed_range.is_some());
    if let Some(value) = sound.fixed_range {
        w.write_f32(value);
    }
}

fn read_jukebox_song(r: &mut WireReader<'_>) -> Result<JukeboxSong, ProtoError> {
    let sound = read_holder(r, read_sound_event)?;
    let description = read_text(r)?;
    let duration = finite_nonnegative(r.read_f32()?)?;
    let comparator_output = read_enum(r, 15)?;
    Ok(JukeboxSong {
        sound,
        description,
        duration,
        comparator_output,
    })
}

fn write_jukebox_song(w: &mut WireWriter, song: &JukeboxSong) {
    write_holder(w, &song.sound, write_sound_event);
    w.raw(&song.description);
    w.write_f32(song.duration);
    w.write_varint(song.comparator_output as i32);
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Nbt {
    Text(String),
    Byte(i8),
    List(u8, Vec<Nbt>),
    Compound(Vec<(String, Nbt)>),
    Ignored,
}

fn nbt_string(r: &mut WireReader<'_>) -> Result<String, ProtoError> {
    let count = usize::from(r.read_u16()?);
    let bytes = r.take(count)?;
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| ProtoError::InvalidUtf8)?
        .to_owned())
}

fn parse_nbt(r: &mut WireReader<'_>, tag: u8, depth: usize) -> Result<Nbt, ProtoError> {
    if depth > 16 {
        return Err(invalid("text NBT depth exceeds 16"));
    }
    match tag {
        1 => Ok(Nbt::Byte(r.read_i8()?)),
        2 => {
            r.take(2)?;
            Ok(Nbt::Ignored)
        }
        3 | 5 => {
            r.take(4)?;
            Ok(Nbt::Ignored)
        }
        4 | 6 => {
            r.take(8)?;
            Ok(Nbt::Ignored)
        }
        7 | 11 | 12 => {
            let count = r.read_i32()?;
            if count < 0 {
                return Err(invalid("negative NBT array length"));
            }
            let width = match tag {
                11 => 4,
                12 => 8,
                _ => 1,
            };
            bound(count as usize, MAX_COMPONENT_BYTES / width)?;
            r.take(count as usize * width)?;
            Ok(Nbt::Ignored)
        }
        8 => Ok(Nbt::Text(nbt_string(r)?)),
        9 => {
            let elem_tag = r.read_u8()?;
            let count = r.read_i32()?;
            if count < 0 {
                return Err(invalid("negative NBT list count"));
            }
            bound(count as usize, MAX_LIST_ENTRIES)?;
            if elem_tag == 0 && count != 0 {
                return Err(invalid("invalid NBT list type"));
            }
            let items = (0..count)
                .map(|_| parse_nbt(r, elem_tag, depth + 1))
                .collect::<Result<_, _>>()?;
            Ok(Nbt::List(elem_tag, items))
        }
        10 => {
            let mut entries = Vec::new();
            loop {
                let child = r.read_u8()?;
                if child == 0 {
                    break;
                }
                bound(entries.len() + 1, MAX_LIST_ENTRIES)?;
                let name = nbt_string(r)?;
                let value = parse_nbt(r, child, depth + 1)?;
                entries.push((name, value));
            }
            Ok(Nbt::Compound(entries))
        }
        _ => Err(invalid("invalid NBT tag")),
    }
}

fn tag_id(value: &Nbt) -> u8 {
    match value {
        Nbt::Text(_) => 8,
        Nbt::Byte(_) => 1,
        Nbt::List(_, _) => 9,
        Nbt::Compound(_) => 10,
        Nbt::Ignored => unreachable!("ignored NBT is never serialized"),
    }
}

fn put_nbt_string(w: &mut WireWriter, value: &str) {
    // The u16 length prefix cannot represent longer strings; every producer is
    // bounded by MAX_COMPONENT_BYTES, so exceeding it is a bug, not input.
    w.write_u16(u16::try_from(value.len()).expect("NBT string exceeds u16 length prefix"));
    w.raw(value.as_bytes());
}

fn put_nbt(w: &mut WireWriter, value: &Nbt) {
    match value {
        Nbt::Text(text) => put_nbt_string(w, text),
        Nbt::Byte(flag) => w.write_i8(*flag),
        Nbt::List(elem, items) => {
            w.write_u8(*elem);
            w.write_i32(items.len() as i32);
            for item in items {
                put_nbt(w, item);
            }
        }
        Nbt::Compound(fields) => {
            for (name, child) in fields {
                w.write_u8(tag_id(child));
                put_nbt_string(w, name);
                put_nbt(w, child);
            }
            w.write_u8(0);
        }
        Nbt::Ignored => unreachable!("ignored NBT is never serialized"),
    }
}

fn get_text<'a>(fields: &'a [(String, Nbt)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .and_then(|(_, val)| {
            if let Nbt::Text(text) = val {
                Some(text.as_str())
            } else {
                None
            }
        })
}

fn safe_color(color: &str) -> bool {
    matches!(
        color,
        "black"
            | "dark_blue"
            | "dark_green"
            | "dark_aqua"
            | "dark_red"
            | "dark_purple"
            | "gold"
            | "gray"
            | "dark_gray"
            | "blue"
            | "green"
            | "aqua"
            | "red"
            | "light_purple"
            | "yellow"
            | "white"
            | "reset"
    ) || (color.len() == 7
        && color.starts_with('#')
        && color[1..].bytes().all(|c| c.is_ascii_hexdigit()))
}

fn sanitize_nbt(value: Nbt, depth: usize) -> Result<Nbt, ProtoError> {
    if depth > 16 {
        return Err(invalid("text nesting exceeds 16"));
    }
    match value {
        Nbt::Text(s) => Ok(Nbt::Text(s)),
        Nbt::List(_, list) => {
            let mut children = Vec::new();
            for value in list {
                let child = sanitize_nbt(value, depth + 1)?;
                match child {
                    Nbt::Compound(_) => children.push(child),
                    Nbt::Text(text) => {
                        children.push(Nbt::Compound(vec![("text".to_owned(), Nbt::Text(text))]))
                    }
                    _ => {}
                }
            }
            Ok(Nbt::List(10, children))
        }
        Nbt::Compound(fields) => {
            let mut safe = Vec::new();
            let content = ["text", "translate", "keybind"]
                .into_iter()
                .find_map(|key| get_text(&fields, key).map(|value| (key, value.to_owned())));
            if let Some((key, value)) = content {
                safe.push((key.to_owned(), Nbt::Text(value)));
            } else {
                safe.push(("text".to_owned(), Nbt::Text(String::new())));
            }
            if get_text(&fields, "translate").is_some() {
                if let Some(fallback) = get_text(&fields, "fallback") {
                    safe.push(("fallback".to_owned(), Nbt::Text(fallback.to_owned())));
                }
                if let Some((_, Nbt::List(_, list))) = fields.iter().find(|(k, _)| k == "with") {
                    let mut args = Vec::new();
                    for val in list.iter().cloned() {
                        let child = sanitize_nbt(val, depth + 1)?;
                        if matches!(child, Nbt::Text(_) | Nbt::Compound(_)) {
                            args.push(child);
                        }
                    }
                    // Mixed NBT list tags cannot be emitted. Network text 'with'
                    // uses list-of-compounds when any argument is structured.
                    let args = args
                        .into_iter()
                        .map(|entry| match entry {
                            Nbt::Text(s) => Nbt::Compound(vec![("text".to_owned(), Nbt::Text(s))]),
                            other => other,
                        })
                        .collect();
                    safe.push(("with".to_owned(), Nbt::List(10, args)));
                }
            }
            if let Some(color) = get_text(&fields, "color") {
                if safe_color(color) {
                    safe.push(("color".to_owned(), Nbt::Text(color.to_owned())));
                }
            }
            for flag in [
                "bold",
                "italic",
                "underlined",
                "strikethrough",
                "obfuscated",
            ] {
                if let Some((_, Nbt::Byte(value @ (0 | 1)))) =
                    fields.iter().find(|(name, _)| name == flag)
                {
                    safe.push((flag.to_owned(), Nbt::Byte(*value)));
                }
            }
            if let Some((_, Nbt::List(_, list))) = fields.iter().find(|(name, _)| name == "extra") {
                let mut children = Vec::new();
                for value in list.iter().cloned() {
                    let child = sanitize_nbt(value, depth + 1)?;
                    children.push(match child {
                        Nbt::Text(s) => Nbt::Compound(vec![("text".to_owned(), Nbt::Text(s))]),
                        Nbt::Compound(_) => child,
                        _ => continue,
                    });
                }
                if !children.is_empty() {
                    safe.push(("extra".to_owned(), Nbt::List(10, children)));
                }
            }
            Ok(Nbt::Compound(safe))
        }
        _ => Ok(Nbt::Compound(vec![(
            "text".to_owned(),
            Nbt::Text(String::new()),
        )])),
    }
}

/// Preserve safe text/translate/keybind content and formatting while dropping
/// click, hover, selector, score, NBT lookup, and custom font fields.
pub fn sanitize_text_component(raw_nbt: &[u8]) -> Result<Vec<u8>, ProtoError> {
    bound(raw_nbt.len(), MAX_COMPONENT_BYTES)?;
    let mut r = WireReader::new(raw_nbt);
    let tag = r.read_u8()?;
    // A zero root is the network's nullable, empty text component. It is
    // present in Vanilla lore patches and cannot carry executable fields.
    if tag == 0 {
        r.finish()?;
        return Ok(vec![0]);
    }
    if !matches!(tag, 8..=10) {
        return Err(invalid("invalid chat component root tag"));
    }
    let parsed = parse_nbt(&mut r, tag, 0)?;
    r.finish()?;
    let safe = sanitize_nbt(parsed, 0)?;
    let mut w = WireWriter::new();
    w.write_u8(tag_id(&safe));
    put_nbt(&mut w, &safe);
    let result = w.into_vec();
    bound(result.len(), MAX_COMPONENT_BYTES)?;
    Ok(result)
}

/// Construct a safe anonymous-NBT plain-text component.
pub fn plain_text_component(text: &str) -> Result<Vec<u8>, ProtoError> {
    bound(text.len(), MAX_COMPONENT_BYTES.saturating_sub(3))?;
    let mut w = WireWriter::new();
    w.write_u8(8);
    put_nbt_string(&mut w, text);
    Ok(w.into_vec())
}

fn read_text(r: &mut WireReader<'_>) -> Result<Vec<u8>, ProtoError> {
    let remaining = r.rest();
    let mut bounded = WireReader::new(&remaining[..remaining.len().min(MAX_COMPONENT_BYTES)]);
    let raw = bounded.read_anonymous_nbt()?;
    r.take(bounded.position())?;
    sanitize_text_component(raw)
}

fn read_stack(r: &mut WireReader<'_>, depth: usize) -> Result<ItemStack, ProtoError> {
    let start = r.position();
    let count = positive_id(r)?;
    if count > 127 {
        return Err(invalid("invalid nested stack count"));
    }
    if count == 0 {
        return Ok(ItemStack::empty());
    }
    let item_id = positive_id(r)?;
    if item_id as usize >= V767_ITEMS.len() {
        return Err(invalid("invalid nested item id"));
    }
    let add = r.read_count(MAX_LIST_ENTRIES)?;
    let remove = r.read_count(MAX_LIST_ENTRIES)?;
    let mut added = Vec::with_capacity(r.bounded_capacity(add, 2));
    let mut seen = HashSet::new();
    for _ in 0..add {
        let type_id = positive_id(r)?;
        if !seen.insert(type_id) {
            return Err(invalid("duplicate nested component"));
        }
        let value = decode_from_reader(type_id, r, depth)?;
        let raw = value.to_raw()?;
        added.push(raw);
        bound(r.position() - start, MAX_STACK_COMPONENTS_BYTES)?;
    }
    let mut removed = Vec::with_capacity(r.bounded_capacity(remove, 1));
    for _ in 0..remove {
        let id = positive_id(r)?;
        if id as usize >= V767_COMPONENTS.len() || !seen.insert(id) {
            return Err(invalid("invalid or duplicate removed component"));
        }
        removed.push(id);
    }
    bound(r.position() - start, MAX_STACK_COMPONENTS_BYTES)?;
    Ok(ItemStack {
        item_id,
        count: count as u8,
        added,
        removed,
    })
}

/// Vanilla `ByteBufCodecs.list()` (used by `cxg.c` `charged_projectiles` and
/// `cxf.c` `bundle_contents`) has **no** entry cap, so no entry cap may reject
/// the wire form. Each entry costs at least one byte, which makes the component
/// byte budget the structural bound.
fn read_stacks(r: &mut WireReader<'_>, depth: usize) -> Result<Vec<ItemStack>, ProtoError> {
    let count = r.read_count(MAX_COMPONENT_BYTES)?;
    let mut stacks = Vec::with_capacity(count.min(MAX_LIST_ENTRIES));
    for _ in 0..count {
        stacks.push(read_stack(r, depth + 1)?);
    }
    Ok(stacks)
}

fn write_stack(w: &mut WireWriter, stack: &ItemStack) {
    w.write_varint(i32::from(stack.count));
    if stack.count == 0 {
        return;
    }
    w.write_varint(stack.item_id as i32);
    w.write_varint(stack.added.len() as i32);
    w.write_varint(stack.removed.len() as i32);
    for component in &stack.added {
        w.write_varint(component.type_id as i32);
        w.raw(&component.data);
    }
    for &id in &stack.removed {
        w.write_varint(id as i32);
    }
}

// Check an externally constructed typed value before allocating its wire
// representation. All size estimates are exact for the corresponding writer.
// In particular this bounds strings, collection lengths, and recursion *prior*
// to attempting serialization, even when the caller did not decode from wire.
fn add_size(total: &mut usize, bytes: usize, limit: usize) -> Result<(), ProtoError> {
    *total = total.saturating_add(bytes);
    bound(*total, limit)
}

fn integer_size(n: u32) -> Result<usize, ProtoError> {
    if n > i32::MAX as u32 {
        return Err(invalid("component integer exceeds VarInt range"));
    }
    Ok(crate::wire::varint_len(n as i32))
}

fn string_size(text: &str) -> Result<usize, ProtoError> {
    bound(text.len(), MAX_COMPONENT_BYTES)?;
    bound(text.encode_utf16().count(), MAX_COMPONENT_BYTES)?;
    Ok(crate::wire::varint_len(text.len() as i32) + text.len())
}

fn list_prefix(count: usize, limit: usize) -> Result<usize, ProtoError> {
    bound(count, limit)?;
    Ok(crate::wire::varint_len(count as i32))
}

fn effect_details_size(mut effect: &PotionEffectDetails) -> Result<usize, ProtoError> {
    let mut size = 0;
    for _ in 0..16 {
        add_size(
            &mut size,
            integer_size(effect.amplifier)? + effect_duration_size(effect.duration)? + 4,
            MAX_COMPONENT_BYTES,
        )?;
        if let Some(hidden) = &effect.hidden {
            effect = hidden;
        } else {
            return Ok(size);
        }
    }
    Err(invalid("potion effect nesting exceeds 16"))
}

fn explosion_size(explosion: &FireworkExplosion) -> Result<usize, ProtoError> {
    if explosion.shape > 4 {
        return Err(invalid("invalid firework explosion shape"));
    }
    let mut size = integer_size(u32::from(explosion.shape))? + 2;
    add_size(
        &mut size,
        list_prefix(explosion.colors.len(), MAX_LIST_ENTRIES)? + explosion.colors.len() * 4,
        MAX_COMPONENT_BYTES,
    )?;
    add_size(
        &mut size,
        list_prefix(explosion.fade_colors.len(), MAX_LIST_ENTRIES)?
            + explosion.fade_colors.len() * 4,
        MAX_COMPONENT_BYTES,
    )?;
    Ok(size)
}

fn nested_stack_size(stack: &ItemStack) -> Result<usize, ProtoError> {
    if stack.count > 127 {
        return Err(invalid("invalid nested stack count"));
    }
    let mut size = integer_size(u32::from(stack.count))?;
    if stack.count == 0 {
        if stack.item_id != 0 || !stack.added.is_empty() || !stack.removed.is_empty() {
            return Err(invalid("noncanonical empty nested stack"));
        }
        return Ok(size);
    }
    if stack.item_id as usize >= V767_ITEMS.len() {
        return Err(invalid("invalid nested item id"));
    }
    add_size(
        &mut size,
        integer_size(stack.item_id)?,
        MAX_STACK_COMPONENTS_BYTES,
    )?;
    add_size(
        &mut size,
        list_prefix(stack.added.len(), MAX_LIST_ENTRIES)?,
        MAX_STACK_COMPONENTS_BYTES,
    )?;
    add_size(
        &mut size,
        list_prefix(stack.removed.len(), MAX_LIST_ENTRIES)?,
        MAX_STACK_COMPONENTS_BYTES,
    )?;
    let mut seen = HashSet::new();
    for raw in &stack.added {
        if !seen.insert(raw.type_id) {
            return Err(invalid("duplicate nested component"));
        }
        bound(raw.data.len(), component_byte_limit(raw.type_id))?;
        let verified = VerifiedComponent::decode(raw)?;
        if matches!(
            verified,
            VerifiedComponent::Container(_)
                | VerifiedComponent::BundleContents(_)
                | VerifiedComponent::ChargedProjectiles(_)
                | VerifiedComponent::Food(_)
        ) {
            return Err(invalid("nested stack-bearing component forbidden"));
        }
        add_size(
            &mut size,
            integer_size(raw.type_id)? + raw.data.len(),
            MAX_STACK_COMPONENTS_BYTES,
        )?;
    }
    for &id in &stack.removed {
        if id as usize >= V767_COMPONENTS.len() || !seen.insert(id) {
            return Err(invalid("invalid or duplicate removed component"));
        }
        add_size(&mut size, integer_size(id)?, MAX_STACK_COMPONENTS_BYTES)?;
    }
    Ok(size)
}

fn identifier_size(value: &str) -> Result<usize, ProtoError> {
    if !valid_identifier(value) {
        return Err(invalid("invalid component identifier"));
    }
    string_size(value)
}

fn id_set_size(set: &IdSet) -> Result<usize, ProtoError> {
    match set {
        IdSet::Tag(name) => Ok(1 + identifier_size(name)?),
        IdSet::Ids(ids) => {
            bound(ids.len(), MAX_LIST_ENTRIES)?;
            // The encoded count is number of IDs + 1.
            let mut size = crate::wire::varint_len((ids.len() + 1) as i32);
            for id in ids {
                add_size(&mut size, integer_size(*id)?, MAX_COMPONENT_BYTES)?;
            }
            Ok(size)
        }
    }
}

fn block_predicate_size(value: &BlockPredicate) -> Result<usize, ProtoError> {
    let mut size = 3; // blocks, properties and nbt option booleans
    if let Some(blocks) = &value.blocks {
        add_size(&mut size, id_set_size(blocks)?, MAX_COMPONENT_BYTES)?;
    }
    if let Some(properties) = &value.properties {
        add_size(
            &mut size,
            list_prefix(properties.len(), MAX_LIST_ENTRIES)?,
            MAX_COMPONENT_BYTES,
        )?;
        for property in properties {
            add_size(
                &mut size,
                string_size(&property.name)? + 1,
                MAX_COMPONENT_BYTES,
            )?;
            match &property.value {
                BlockPropertyValue::Exact(exact) => {
                    add_size(&mut size, string_size(exact)?, MAX_COMPONENT_BYTES)?;
                }
                BlockPropertyValue::Range { min, max } => {
                    let mut bounds = 2; // min and max presence booleans
                    if let Some(min) = min {
                        bounds += string_size(min)?;
                    }
                    if let Some(max) = max {
                        bounds += string_size(max)?;
                    }
                    add_size(&mut size, bounds, MAX_COMPONENT_BYTES)?;
                }
            }
        }
    }
    if let Some(nbt) = &value.nbt {
        add_size(
            &mut size,
            validate_opaque_nbt(nbt, 10)?,
            MAX_COMPONENT_BYTES,
        )?;
    }
    Ok(size)
}

fn text_size(text: &[u8]) -> Result<usize, ProtoError> {
    if sanitize_text_component(text)? != text {
        return Err(invalid("noncanonical text component"));
    }
    Ok(text.len())
}

fn sound_size(sound: &SoundEvent) -> Result<usize, ProtoError> {
    let mut size = identifier_size(&sound.name)? + 1;
    if let Some(range) = sound.fixed_range {
        finite_nonnegative(range)?;
        add_size(&mut size, 4, MAX_COMPONENT_BYTES)?;
    }
    Ok(size)
}

fn holder_size<T>(
    holder: &Holder<T>,
    inline_size: impl FnOnce(&T) -> Result<usize, ProtoError>,
) -> Result<usize, ProtoError> {
    match holder {
        Holder::Registry(id) => holder_registry_size(*id),
        Holder::Inline(value) => Ok(1 + inline_size(value)?),
    }
}

fn trim_material_size(material: &TrimMaterial) -> Result<usize, ProtoError> {
    let mut size = identifier_size(&material.asset_name)? + integer_size(material.ingredient)? + 4;
    add_size(
        &mut size,
        list_prefix(material.overrides.len(), MAX_LIST_ENTRIES)?,
        MAX_COMPONENT_BYTES,
    )?;
    for (id, asset) in &material.overrides {
        add_size(
            &mut size,
            integer_size(*id)? + string_size(asset)?,
            MAX_COMPONENT_BYTES,
        )?;
    }
    add_size(
        &mut size,
        text_size(&material.description)?,
        MAX_COMPONENT_BYTES,
    )?;
    Ok(size)
}

fn trim_pattern_size(pattern: &TrimPattern) -> Result<usize, ProtoError> {
    Ok(identifier_size(&pattern.asset_id)?
        + integer_size(pattern.template)?
        + text_size(&pattern.description)?
        + 1)
}

fn jukebox_song_size(song: &JukeboxSong) -> Result<usize, ProtoError> {
    finite_nonnegative(song.duration)?;
    if song.comparator_output > 15 {
        return Err(invalid("jukebox comparator output exceeds 15"));
    }
    Ok(holder_size(&song.sound, sound_size)?
        + text_size(&song.description)?
        + 4
        + integer_size(song.comparator_output.into())?)
}

fn list_of_stacks_size(stacks: &[ItemStack], limit: usize) -> Result<usize, ProtoError> {
    let mut size = list_prefix(stacks.len(), limit)?;
    for stack in stacks {
        add_size(&mut size, nested_stack_size(stack)?, MAX_COMPONENT_BYTES)?;
    }
    Ok(size)
}

fn book_page_count(pages: usize) -> Result<usize, ProtoError> {
    bound(pages, MAX_BOOK_PAGES)?;
    list_prefix(pages, MAX_BOOK_PAGES)
}

fn book_string_size(value: &str, limit: usize) -> Result<usize, ProtoError> {
    validate_book_string(value, limit)?;
    string_size(value)
}

fn verified_size(value: &VerifiedComponent) -> Result<usize, ProtoError> {
    let mut size: usize;
    match value {
        VerifiedComponent::CustomData(data)
        | VerifiedComponent::IntangibleProjectile(data)
        | VerifiedComponent::DebugStickState(data)
        | VerifiedComponent::EntityData(data)
        | VerifiedComponent::BucketEntityData(data)
        | VerifiedComponent::BlockEntityData(data)
        | VerifiedComponent::ContainerLoot(data) => size = validate_opaque_nbt(data, 10)?,
        // `minecraft:lock` is a text component (`TAG_String` / `TAG_List` / `TAG_Compound`).
        VerifiedComponent::Lock(data) => size = validate_text_root(data)?,
        // `minecraft:recipes` is `Codec.list(ResourceLocation.CODEC)` with no
        // `networkSynchronized` codec, so the derived
        // `fromCodecWithRegistries` value is an anonymous NBT tag whose root is
        // the list tag (`9`), not a compound.
        VerifiedComponent::Recipes(data) => size = validate_opaque_nbt(data, 9)?,
        // Encoding goes through the same decoration schema as decoding so a
        // caller cannot fabricate a `MapDecorations` value vanilla rejects.
        VerifiedComponent::MapDecorations(data) => size = validate_map_decorations(data)?,
        VerifiedComponent::MaxStackSize(n) => {
            if !(1..=99).contains(n) {
                return Err(invalid("stack size outside 1..=99"));
            }
            size = integer_size(*n)?;
        }
        VerifiedComponent::MaxDamage(n) => size = integer_size(*n)?,
        VerifiedComponent::CustomModelData(n) | VerifiedComponent::MapId(n) => {
            size = crate::wire::varint_len(*n);
        }
        VerifiedComponent::CustomName(text) | VerifiedComponent::ItemName(text) => {
            size = text_size(text)?;
        }
        VerifiedComponent::Lore(lines) => {
            size = list_prefix(lines.len(), MAX_LORE_LINES)?;
            for line in lines {
                add_size(&mut size, text_size(line)?, MAX_COMPONENT_BYTES)?;
            }
        }
        VerifiedComponent::CanPlaceOn { predicates, .. }
        | VerifiedComponent::CanBreak { predicates, .. } => {
            size = list_prefix(predicates.len(), MAX_LIST_ENTRIES)? + 1;
            for predicate in predicates {
                add_size(
                    &mut size,
                    block_predicate_size(predicate)?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::AttributeModifiers { entries, .. } => {
            size = list_prefix(entries.len(), MAX_LIST_ENTRIES)? + 1;
            for modifier in entries {
                if !modifier.amount.is_finite() || modifier.operation > 2 || modifier.slot > 9 {
                    return Err(invalid("invalid attribute modifier"));
                }
                add_size(
                    &mut size,
                    integer_size(modifier.attribute)?
                        + string_size(&modifier.id)?
                        + 8
                        + integer_size(modifier.operation.into())?
                        + integer_size(modifier.slot.into())?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::Rarity(n) => {
            if *n > 3 {
                return Err(invalid("invalid rarity"));
            }
            size = integer_size(u32::from(*n))?;
        }
        VerifiedComponent::BaseColor(n) => {
            if *n > 15 {
                return Err(invalid("invalid dye color"));
            }
            size = integer_size(u32::from(*n))?;
        }
        VerifiedComponent::Enchantments { entries, .. }
        | VerifiedComponent::StoredEnchantments { entries, .. } => {
            size = list_prefix(entries.len(), MAX_LIST_ENTRIES)? + 1;
            for entry in entries {
                if !(1..=255).contains(&entry.level) {
                    return Err(invalid("enchantment level outside 1..=255"));
                }
                add_size(
                    &mut size,
                    integer_size(entry.id)? + integer_size(entry.level)?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::EnchantmentGlintOverride(_) | VerifiedComponent::Unbreakable(_) => {
            size = 1
        }
        VerifiedComponent::HideAdditionalTooltip
        | VerifiedComponent::HideTooltip
        | VerifiedComponent::CreativeSlotLock
        | VerifiedComponent::FireResistant => size = 0,
        VerifiedComponent::Damage(n) | VerifiedComponent::RepairCost(n) => size = integer_size(*n)?,
        VerifiedComponent::MapColor(_) => size = 4,
        VerifiedComponent::MapPostProcessing(value) => {
            if *value > 1 {
                return Err(invalid("invalid map post-processing mode"));
            }
            size = integer_size((*value).into())?;
        }
        // `cxg.c`/`cxf.c` are `ItemStack.OPTIONAL_STREAM_CODEC.apply(
        // ByteBufCodecs.list())`: the Vanilla list has no entry cap, so the only
        // legitimate bound is the component byte budget (each entry costs at
        // least one byte).
        VerifiedComponent::ChargedProjectiles(stacks) => {
            size = list_of_stacks_size(stacks, MAX_COMPONENT_BYTES)?;
        }
        VerifiedComponent::BundleContents(stacks) => {
            size = list_of_stacks_size(stacks, MAX_COMPONENT_BYTES)?;
        }
        VerifiedComponent::OminousBottleAmplifier(n) => {
            if *n > 4 {
                return Err(invalid("invalid ominous bottle amplifier"));
            }
            size = integer_size(*n)?;
        }
        VerifiedComponent::DyedColor { .. } => size = 5,
        VerifiedComponent::Food(food) => {
            finite_nonnegative(food.saturation)?;
            finite_nonnegative(food.seconds_to_eat)?;
            // nutrition, saturation, canAlwaysEat, eatSeconds, the
            // `usingConvertsTo` presence bool and its stack, then the effects.
            size = integer_size(food.nutrition)? + 4 + 1 + 4 + 1;
            if let Some(stack) = &food.converts_to {
                add_size(&mut size, nested_stack_size(stack)?, MAX_COMPONENT_BYTES)?;
            }
            add_size(
                &mut size,
                list_prefix(food.effects.len(), MAX_LIST_ENTRIES)?,
                MAX_COMPONENT_BYTES,
            )?;
            for effect in &food.effects {
                probability(effect.probability)?;
                add_size(
                    &mut size,
                    mob_effect_size(&effect.effect)? + 4,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::Tool(tool) => {
            finite_nonnegative(tool.default_mining_speed)?;
            size = list_prefix(tool.rules.len(), MAX_LIST_ENTRIES)?
                + 4
                + integer_size(tool.damage_per_block)?;
            for rule in &tool.rules {
                let mut bytes = id_set_size(&rule.blocks)? + 2;
                if let Some(speed) = rule.speed {
                    finite_nonnegative(speed)?;
                    bytes += 4;
                }
                add_size(&mut size, bytes, MAX_COMPONENT_BYTES)?;
            }
        }
        VerifiedComponent::PotionContents(potion) => {
            size = 2; // optional potion and colour presence flags
            if let Some(id) = potion.potion {
                add_size(&mut size, integer_size(id)?, MAX_COMPONENT_BYTES)?;
            }
            if potion.custom_color.is_some() {
                add_size(&mut size, 4, MAX_COMPONENT_BYTES)?;
            }
            add_size(
                &mut size,
                list_prefix(potion.effects.len(), MAX_LIST_ENTRIES)?,
                MAX_COMPONENT_BYTES,
            )?;
            for effect in &potion.effects {
                add_size(&mut size, mob_effect_size(effect)?, MAX_COMPONENT_BYTES)?;
            }
        }
        VerifiedComponent::SuspiciousStewEffects(effects) => {
            size = list_prefix(effects.len(), MAX_LIST_ENTRIES)?;
            for &(id, duration) in effects {
                add_size(
                    &mut size,
                    integer_size(id)? + integer_size(duration)?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::Fireworks {
            flight_duration,
            explosions,
        } => {
            if *flight_duration > 255 {
                return Err(invalid("invalid firework flight duration"));
            }
            size =
                integer_size(*flight_duration)? + list_prefix(explosions.len(), MAX_LIST_ENTRIES)?;
            for explosion in explosions {
                add_size(&mut size, explosion_size(explosion)?, MAX_COMPONENT_BYTES)?;
            }
        }
        VerifiedComponent::FireworkExplosion(explosion) => size = explosion_size(explosion)?,
        VerifiedComponent::BannerPatterns(patterns) => {
            size = list_prefix(patterns.len(), MAX_LIST_ENTRIES)?;
            for pattern in patterns {
                if pattern.color > 15 {
                    return Err(invalid("invalid banner dye"));
                }
                match &pattern.pattern {
                    // `dpx.d` writes `id + 1`, so registry id 0 is legal.
                    BannerPatternKind::Registry(id) => {
                        add_size(&mut size, holder_registry_size(*id)?, MAX_COMPONENT_BYTES)?;
                    }
                    BannerPatternKind::Inline {
                        asset_id,
                        translation_key,
                    } => {
                        add_size(
                            &mut size,
                            1 + string_size(asset_id)? + string_size(translation_key)?,
                            MAX_COMPONENT_BYTES,
                        )?;
                    }
                }
                add_size(
                    &mut size,
                    integer_size(u32::from(pattern.color))?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::WritableBookContent(pages) => {
            size = book_page_count(pages.len())?;
            for page in pages {
                add_size(
                    &mut size,
                    book_string_size(&page.text, MAX_WRITABLE_BOOK_PAGE_CHARS)? + 1,
                    writable_book_byte_limit(),
                )?;
                if let Some(filtered) = &page.filtered {
                    add_size(
                        &mut size,
                        book_string_size(filtered, MAX_WRITABLE_BOOK_PAGE_CHARS)?,
                        writable_book_byte_limit(),
                    )?;
                }
            }
        }
        VerifiedComponent::WrittenBookContent(book) => {
            if book.generation > 3 {
                return Err(invalid("invalid written book generation"));
            }
            size = book_string_size(&book.title, MAX_WRITTEN_BOOK_TITLE_CHARS)?
                + 1
                + book_string_size(&book.author, MAX_WRITTEN_BOOK_AUTHOR_CHARS)?
                + integer_size(book.generation.into())?
                + book_page_count(book.pages.len())?
                + 1;
            if let Some(filtered) = &book.filtered_title {
                add_size(
                    &mut size,
                    book_string_size(filtered, MAX_WRITTEN_BOOK_TITLE_CHARS)?,
                    written_book_byte_limit(),
                )?;
            }
            for page in &book.pages {
                add_size(
                    &mut size,
                    text_size(&page.text)? + 1,
                    written_book_byte_limit(),
                )?;
                if let Some(filtered) = &page.filtered {
                    add_size(&mut size, text_size(filtered)?, written_book_byte_limit())?;
                }
            }
        }
        VerifiedComponent::Trim(trim) => {
            size = holder_size(&trim.material, trim_material_size)?
                + holder_size(&trim.pattern, trim_pattern_size)?
                + 1;
        }
        VerifiedComponent::JukeboxPlayable(playable) => {
            size = 2;
            add_size(
                &mut size,
                match &playable.song {
                    JukeboxSongRef::Name(name) => identifier_size(name)?,
                    JukeboxSongRef::Holder(song) => holder_size(song, jukebox_song_size)?,
                },
                MAX_COMPONENT_BYTES,
            )?;
        }
        VerifiedComponent::LodestoneTracker(tracker) => {
            size = 2;
            if let Some((dimension, pos)) = &tracker.position {
                if BlockPos::unpack(pos.pack()) != *pos {
                    return Err(invalid("lodestone position outside packed bounds"));
                }
                add_size(
                    &mut size,
                    identifier_size(dimension)? + 8,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::NoteBlockSound(name) => size = identifier_size(name)?,
        VerifiedComponent::PotDecorations(ids) => {
            size = list_prefix(ids.len(), 4)?;
            for id in ids {
                add_size(&mut size, integer_size(*id)?, MAX_COMPONENT_BYTES)?;
            }
        }
        VerifiedComponent::Bees(bees) => {
            size = list_prefix(bees.len(), MAX_LIST_ENTRIES)?;
            for bee in bees {
                add_size(
                    &mut size,
                    validate_opaque_nbt(&bee.nbt, 10)?
                        + integer_size(bee.ticks_in_hive)?
                        + integer_size(bee.min_ticks_in_hive)?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::Instrument(instrument) => match instrument {
            Instrument::Registry(id) => size = holder_registry_size(*id)?,
            Instrument::Inline {
                sound,
                use_duration,
                range,
            } => {
                finite_nonnegative(*range)?;
                // holder tag, sound holder, VarInt useDuration, FLOAT range.
                size = 1 + holder_size(sound, sound_size)? + integer_size(*use_duration)? + 4;
            }
        },
        VerifiedComponent::BlockState(properties) => {
            size = list_prefix(properties.len(), MAX_LIST_ENTRIES)?;
            for (key, val) in properties {
                add_size(
                    &mut size,
                    string_size(key)? + string_size(val)?,
                    MAX_COMPONENT_BYTES,
                )?;
            }
        }
        VerifiedComponent::Profile(profile) => {
            size = 2;
            if let Some(name) = &profile.name {
                add_size(&mut size, string_size(name)?, MAX_COMPONENT_BYTES)?;
            }
            if profile.uuid.is_some() {
                add_size(&mut size, 16, MAX_COMPONENT_BYTES)?;
            }
            add_size(
                &mut size,
                list_prefix(profile.properties.len(), MAX_LIST_ENTRIES)?,
                MAX_COMPONENT_BYTES,
            )?;
            for prop in &profile.properties {
                add_size(
                    &mut size,
                    string_size(&prop.name)? + string_size(&prop.value)? + 1,
                    MAX_COMPONENT_BYTES,
                )?;
                if let Some(sig) = &prop.signature {
                    add_size(&mut size, string_size(sig)?, MAX_COMPONENT_BYTES)?;
                }
            }
        }
        VerifiedComponent::Container(stacks) => {
            size = list_prefix(stacks.len(), MAX_CONTAINER_SLOTS)?;
            for stack in stacks {
                add_size(&mut size, nested_stack_size(stack)?, MAX_COMPONENT_BYTES)?;
            }
        }
    }
    bound(size, name_byte_limit(value.registry_name()))?;
    Ok(size)
}

impl VerifiedComponent {
    pub fn decode(raw: &RawComponent) -> Result<Self, ProtoError> {
        bound(raw.data.len(), component_byte_limit(raw.type_id))?;
        let mut r = WireReader::new(&raw.data);
        let component = decode_from_reader(raw.type_id, &mut r, 0)?;
        r.finish()?;
        Ok(component)
    }

    fn registry_name(&self) -> &'static str {
        match self {
            Self::CustomData(_) => "minecraft:custom_data",
            Self::MaxStackSize(_) => "minecraft:max_stack_size",
            Self::MaxDamage(_) => "minecraft:max_damage",
            Self::CanPlaceOn { .. } => "minecraft:can_place_on",
            Self::CanBreak { .. } => "minecraft:can_break",
            Self::AttributeModifiers { .. } => "minecraft:attribute_modifiers",
            Self::CustomModelData(_) => "minecraft:custom_model_data",
            Self::CreativeSlotLock => "minecraft:creative_slot_lock",
            Self::IntangibleProjectile(_) => "minecraft:intangible_projectile",
            Self::Food(_) => "minecraft:food",
            Self::FireResistant => "minecraft:fire_resistant",
            Self::Tool(_) => "minecraft:tool",
            Self::MapColor(_) => "minecraft:map_color",
            Self::MapId(_) => "minecraft:map_id",
            Self::MapDecorations(_) => "minecraft:map_decorations",
            Self::MapPostProcessing(_) => "minecraft:map_post_processing",
            Self::ChargedProjectiles(_) => "minecraft:charged_projectiles",
            Self::BundleContents(_) => "minecraft:bundle_contents",
            Self::WritableBookContent(_) => "minecraft:writable_book_content",
            Self::WrittenBookContent(_) => "minecraft:written_book_content",
            Self::Trim(_) => "minecraft:trim",
            Self::DebugStickState(_) => "minecraft:debug_stick_state",
            Self::EntityData(_) => "minecraft:entity_data",
            Self::BucketEntityData(_) => "minecraft:bucket_entity_data",
            Self::BlockEntityData(_) => "minecraft:block_entity_data",
            Self::JukeboxPlayable(_) => "minecraft:jukebox_playable",
            Self::Recipes(_) => "minecraft:recipes",
            Self::LodestoneTracker(_) => "minecraft:lodestone_tracker",
            Self::NoteBlockSound(_) => "minecraft:note_block_sound",
            Self::PotDecorations(_) => "minecraft:pot_decorations",
            Self::Bees(_) => "minecraft:bees",
            Self::Lock(_) => "minecraft:lock",
            Self::ContainerLoot(_) => "minecraft:container_loot",
            Self::CustomName(_) => "minecraft:custom_name",
            Self::ItemName(_) => "minecraft:item_name",
            Self::Lore(_) => "minecraft:lore",
            Self::Rarity(_) => "minecraft:rarity",
            Self::Enchantments { .. } => "minecraft:enchantments",
            Self::StoredEnchantments { .. } => "minecraft:stored_enchantments",
            Self::EnchantmentGlintOverride(_) => "minecraft:enchantment_glint_override",
            Self::Unbreakable(_) => "minecraft:unbreakable",
            Self::Damage(_) => "minecraft:damage",
            Self::RepairCost(_) => "minecraft:repair_cost",
            Self::DyedColor { .. } => "minecraft:dyed_color",
            Self::BaseColor(_) => "minecraft:base_color",
            Self::PotionContents(_) => "minecraft:potion_contents",
            Self::SuspiciousStewEffects(_) => "minecraft:suspicious_stew_effects",
            Self::OminousBottleAmplifier(_) => "minecraft:ominous_bottle_amplifier",
            Self::Fireworks { .. } => "minecraft:fireworks",
            Self::FireworkExplosion(_) => "minecraft:firework_explosion",
            Self::BannerPatterns(_) => "minecraft:banner_patterns",
            Self::HideAdditionalTooltip => "minecraft:hide_additional_tooltip",
            Self::HideTooltip => "minecraft:hide_tooltip",
            Self::Instrument(_) => "minecraft:instrument",
            Self::BlockState(_) => "minecraft:block_state",
            Self::Profile(_) => "minecraft:profile",
            Self::Container(_) => "minecraft:container",
        }
    }

    /// Encode the canonical Vanilla 767 payload and verify its shape and bounds.
    pub fn to_raw(&self) -> Result<RawComponent, ProtoError> {
        verified_size(self)?;
        let type_id = V767_COMPONENTS
            .iter()
            .position(|name| *name == self.registry_name())
            .ok_or_else(|| invalid("component registry entry absent"))?
            as u32;
        let mut w = WireWriter::new();
        match self {
            Self::CustomData(nbt)
            | Self::IntangibleProjectile(nbt)
            | Self::MapDecorations(nbt)
            | Self::DebugStickState(nbt)
            | Self::EntityData(nbt)
            | Self::BucketEntityData(nbt)
            | Self::BlockEntityData(nbt)
            | Self::Recipes(nbt)
            | Self::Lock(nbt)
            | Self::ContainerLoot(nbt) => w.raw(nbt),
            Self::MaxStackSize(value) | Self::MaxDamage(value) => w.write_varint(*value as i32),
            Self::CustomModelData(value) | Self::MapId(value) => w.write_varint(*value),
            Self::CustomName(raw) | Self::ItemName(raw) => w.raw(raw),
            Self::Lore(lines) => put_list(&mut w, lines, |w, line| w.raw(line)),
            Self::CanPlaceOn {
                predicates,
                show_in_tooltip,
            }
            | Self::CanBreak {
                predicates,
                show_in_tooltip,
            } => {
                put_list(&mut w, predicates, write_block_predicate);
                w.write_bool(*show_in_tooltip);
            }
            Self::AttributeModifiers {
                entries,
                show_in_tooltip,
            } => {
                put_list(&mut w, entries, |w, modifier| {
                    w.write_varint(modifier.attribute as i32);
                    w.write_string(&modifier.id);
                    w.write_f64(modifier.amount);
                    w.write_varint(i32::from(modifier.operation));
                    w.write_varint(i32::from(modifier.slot));
                });
                w.write_bool(*show_in_tooltip);
            }
            Self::Rarity(rarity) | Self::BaseColor(rarity) => w.write_varint(i32::from(*rarity)),
            Self::Enchantments {
                entries,
                show_in_tooltip,
            }
            | Self::StoredEnchantments {
                entries,
                show_in_tooltip,
            } => write_enchantments(&mut w, entries, *show_in_tooltip),
            Self::EnchantmentGlintOverride(value) | Self::Unbreakable(value) => {
                w.write_bool(*value)
            }
            Self::CreativeSlotLock | Self::FireResistant => {}
            Self::Damage(value) | Self::RepairCost(value) | Self::OminousBottleAmplifier(value) => {
                w.write_varint(*value as i32)
            }
            Self::MapColor(color) => w.write_u32(*color),
            Self::MapPostProcessing(mode) => w.write_varint(i32::from(*mode)),
            Self::ChargedProjectiles(stacks) | Self::BundleContents(stacks) => {
                put_list(&mut w, stacks, write_stack);
            }
            Self::DyedColor {
                rgb,
                show_in_tooltip,
            } => {
                w.write_u32(*rgb);
                w.write_bool(*show_in_tooltip);
            }
            Self::Food(food) => {
                w.write_varint(food.nutrition as i32);
                w.write_f32(food.saturation);
                w.write_bool(food.can_always_eat);
                w.write_f32(food.seconds_to_eat);
                w.write_bool(food.converts_to.is_some());
                if let Some(stack) = &food.converts_to {
                    write_stack(&mut w, stack);
                }
                put_list(&mut w, &food.effects, |w, effect| {
                    write_mob_effect(w, &effect.effect);
                    w.write_f32(effect.probability);
                });
            }
            Self::Tool(tool) => {
                put_list(&mut w, &tool.rules, |w, rule| {
                    write_id_set(w, &rule.blocks);
                    w.write_bool(rule.speed.is_some());
                    if let Some(speed) = rule.speed {
                        w.write_f32(speed);
                    }
                    w.write_bool(rule.correct_drop_for_blocks.is_some());
                    if let Some(yes) = rule.correct_drop_for_blocks {
                        w.write_bool(yes);
                    }
                });
                w.write_f32(tool.default_mining_speed);
                w.write_varint(tool.damage_per_block as i32);
            }
            Self::PotionContents(potion) => {
                w.write_bool(potion.potion.is_some());
                if let Some(id) = potion.potion {
                    w.write_varint(id as i32);
                }
                w.write_bool(potion.custom_color.is_some());
                if let Some(color) = potion.custom_color {
                    w.write_u32(color);
                }
                put_list(&mut w, &potion.effects, write_mob_effect);
            }
            Self::SuspiciousStewEffects(effects) => {
                put_list(&mut w, effects, |w, (id, duration)| {
                    w.write_varint(*id as i32);
                    w.write_varint(*duration as i32);
                })
            }
            Self::Fireworks {
                flight_duration,
                explosions,
            } => {
                w.write_varint(*flight_duration as i32);
                put_list(&mut w, explosions, write_explosion);
            }
            Self::FireworkExplosion(explosion) => write_explosion(&mut w, explosion),
            Self::BannerPatterns(patterns) => put_list(&mut w, patterns, |w, p| {
                match &p.pattern {
                    // `dpx.d = ByteBufCodecs.holder(BANNER_PATTERN, dpx.b)`, so
                    // a registry pattern is written as `id + 1`.
                    BannerPatternKind::Registry(id) => write_holder_tag(w, Some(*id)),
                    BannerPatternKind::Inline {
                        asset_id,
                        translation_key,
                    } => {
                        w.write_varint(0);
                        w.write_string(asset_id);
                        w.write_string(translation_key);
                    }
                }
                w.write_varint(i32::from(p.color));
            }),
            Self::HideAdditionalTooltip | Self::HideTooltip => {}
            Self::WritableBookContent(pages) => {
                put_list(&mut w, pages, |w, page| {
                    w.write_string(&page.text);
                    w.write_bool(page.filtered.is_some());
                    if let Some(filtered) = &page.filtered {
                        w.write_string(filtered);
                    }
                });
            }
            Self::WrittenBookContent(book) => {
                w.write_string(&book.title);
                w.write_bool(book.filtered_title.is_some());
                if let Some(filtered) = &book.filtered_title {
                    w.write_string(filtered);
                }
                w.write_string(&book.author);
                w.write_varint(i32::from(book.generation));
                put_list(&mut w, &book.pages, |w, page| {
                    w.raw(&page.text);
                    w.write_bool(page.filtered.is_some());
                    if let Some(filtered) = &page.filtered {
                        w.raw(filtered);
                    }
                });
                w.write_bool(book.resolved);
            }
            Self::Trim(trim) => {
                write_holder(&mut w, &trim.material, write_trim_material);
                write_holder(&mut w, &trim.pattern, write_trim_pattern);
                w.write_bool(trim.show_in_tooltip);
            }
            Self::JukeboxPlayable(playable) => {
                match &playable.song {
                    JukeboxSongRef::Name(name) => {
                        w.write_bool(false);
                        w.write_string(name);
                    }
                    JukeboxSongRef::Holder(holder) => {
                        w.write_bool(true);
                        write_holder(&mut w, holder, write_jukebox_song);
                    }
                }
                w.write_bool(playable.show_in_tooltip);
            }
            Self::LodestoneTracker(tracker) => {
                w.write_bool(tracker.position.is_some());
                if let Some((dimension, pos)) = &tracker.position {
                    w.write_string(dimension);
                    w.write_position(*pos);
                }
                w.write_bool(tracker.tracked);
            }
            Self::NoteBlockSound(name) => w.write_string(name),
            Self::PotDecorations(ids) => put_list(&mut w, ids, |w, id| w.write_varint(*id as i32)),
            Self::Bees(bees) => put_list(&mut w, bees, |w, bee| {
                w.raw(&bee.nbt);
                w.write_varint(bee.ticks_in_hive as i32);
                w.write_varint(bee.min_ticks_in_hive as i32);
            }),
            Self::Instrument(instrument) => write_instrument(&mut w, instrument),
            Self::BlockState(properties) => put_list(&mut w, properties, |w, (key, val)| {
                w.write_string(key);
                w.write_string(val);
            }),
            Self::Profile(profile) => {
                w.write_bool(profile.name.is_some());
                if let Some(name) = &profile.name {
                    w.write_string(name);
                }
                w.write_bool(profile.uuid.is_some());
                if let Some(uuid) = &profile.uuid {
                    w.write_uuid(uuid);
                }
                put_list(&mut w, &profile.properties, |w, prop| {
                    w.write_string(&prop.name);
                    w.write_string(&prop.value);
                    w.write_bool(prop.signature.is_some());
                    if let Some(sig) = &prop.signature {
                        w.write_string(sig);
                    }
                });
            }
            Self::Container(stacks) => put_list(&mut w, stacks, write_stack),
        }
        let raw = RawComponent {
            type_id,
            data: w.into_vec(),
        };
        bound(raw.data.len(), name_byte_limit(self.registry_name()))?;
        let decoded = Self::decode(&raw)?;
        if &decoded != self {
            return Err(invalid("component is not canonical"));
        }
        Ok(raw)
    }
}

/// Consume one of the supported protocol-767 components from a larger slot
/// stream, retaining exact framing while validating its typed shape.
pub(crate) fn read_component_from_wire(
    type_id: u32,
    reader: &mut WireReader<'_>,
) -> Result<RawComponent, ProtoError> {
    let start = reader.position();
    let value = decode_from_reader(type_id, reader, 0)?;
    bound(reader.position() - start, component_byte_limit(type_id))?;
    value.to_raw()
}

pub(crate) fn is_verified_component_type(type_id: u32) -> bool {
    V767_COMPONENTS.get(type_id as usize).is_some()
}

fn decode_from_reader(
    type_id: u32,
    r: &mut WireReader<'_>,
    depth: usize,
) -> Result<VerifiedComponent, ProtoError> {
    let name = V767_COMPONENTS
        .get(type_id as usize)
        .ok_or_else(|| invalid("unknown data component type"))?;
    Ok(match *name {
        "minecraft:custom_data" => VerifiedComponent::CustomData(read_opaque_nbt(r, 10)?),
        "minecraft:max_stack_size" => {
            let count = positive_id(r)?;
            if !(1..=99).contains(&count) {
                return Err(invalid("stack size outside 1..=99"));
            }
            VerifiedComponent::MaxStackSize(count)
        }
        "minecraft:max_damage" => VerifiedComponent::MaxDamage(positive_id(r)?),
        "minecraft:can_place_on" => VerifiedComponent::CanPlaceOn {
            predicates: read_list(r, read_block_predicate)?,
            show_in_tooltip: r.read_bool()?,
        },
        "minecraft:can_break" => VerifiedComponent::CanBreak {
            predicates: read_list(r, read_block_predicate)?,
            show_in_tooltip: r.read_bool()?,
        },
        "minecraft:attribute_modifiers" => VerifiedComponent::AttributeModifiers {
            entries: read_list(r, |r| {
                let attribute = positive_id(r)?;
                let id = read_string(r)?;
                let amount = r.read_f64()?;
                if !amount.is_finite() {
                    return Err(invalid("invalid attribute modifier amount"));
                }
                let operation = read_enum(r, 2)?;
                let slot = read_enum(r, 9)?;
                Ok(AttributeModifier {
                    attribute,
                    id,
                    amount,
                    operation,
                    slot,
                })
            })?,
            show_in_tooltip: r.read_bool()?,
        },
        "minecraft:custom_model_data" => VerifiedComponent::CustomModelData(r.read_varint()?),
        "minecraft:creative_slot_lock" => VerifiedComponent::CreativeSlotLock,
        // Vanilla `DataComponents.INTANGIBLE_PROJECTILE` is
        // `DataComponentType.builder().persistent(Unit.CODEC)` with no
        // `networkSynchronized`, and `DataComponentType.Builder.build()` derives
        // the missing stream codec as
        // `ByteBufCodecs.fromCodecWithRegistries(codec)`. That writes the
        // codec's tag through `FriendlyByteBuf.writeNbt` -> `NbtIo.writeAnyTag`,
        // i.e. an *anonymous* NBT tag (no root name), and `Unit.CODEC` is
        // `Codec.unit(Unit.INSTANCE)`, whose encode is `ops.emptyMap()`: the
        // wire value is the empty compound `0a 00`, not zero bytes. `Unit`'s
        // map decoder ignores the map contents, so only the compound root is
        // required; the payload stays verbatim opaque NBT.
        "minecraft:intangible_projectile" => {
            VerifiedComponent::IntangibleProjectile(read_opaque_nbt(r, 10)?)
        }
        "minecraft:food" => {
            if depth >= MAX_CONTAINER_DEPTH {
                return Err(invalid("nested food component forbidden"));
            }
            let nutrition = positive_id(r)?;
            let saturation = finite_nonnegative(r.read_f32()?)?;
            let can_always_eat = r.read_bool()?;
            let seconds_to_eat = finite_nonnegative(r.read_f32()?)?;
            // `ItemStack.OPTIONAL_STREAM_CODEC` inside `ByteBufCodecs
            // .optional()`: a presence BOOL, then the stack (whose own leading
            // VarInt is zero for an empty stack).
            let converts_to = if r.read_bool()? {
                Some(read_stack(r, depth + 1)?)
            } else {
                None
            };
            let effects = read_list(r, |r| {
                Ok(FoodEffect {
                    effect: read_mob_effect(r)?,
                    probability: probability(r.read_f32()?)?,
                })
            })?;
            VerifiedComponent::Food(Food {
                nutrition,
                saturation,
                can_always_eat,
                seconds_to_eat,
                converts_to,
                effects,
            })
        }
        "minecraft:fire_resistant" => VerifiedComponent::FireResistant,
        "minecraft:tool" => VerifiedComponent::Tool(Tool {
            rules: read_list(r, |r| {
                let blocks = read_id_set(r)?;
                let speed = if r.read_bool()? {
                    Some(finite_nonnegative(r.read_f32()?)?)
                } else {
                    None
                };
                let correct_drop_for_blocks = if r.read_bool()? {
                    Some(r.read_bool()?)
                } else {
                    None
                };
                Ok(ToolRule {
                    blocks,
                    speed,
                    correct_drop_for_blocks,
                })
            })?,
            default_mining_speed: finite_nonnegative(r.read_f32()?)?,
            damage_per_block: positive_id(r)?,
        }),
        "minecraft:map_color" => VerifiedComponent::MapColor(r.read_u32()?),
        "minecraft:map_id" => VerifiedComponent::MapId(r.read_varint()?),
        "minecraft:map_decorations" => VerifiedComponent::MapDecorations(read_map_decorations(r)?),
        "minecraft:map_post_processing" => VerifiedComponent::MapPostProcessing(read_enum(r, 1)?),
        "minecraft:charged_projectiles" => {
            if depth >= MAX_CONTAINER_DEPTH {
                return Err(invalid("nested charged projectiles forbidden"));
            }
            VerifiedComponent::ChargedProjectiles(read_stacks(r, depth)?)
        }
        "minecraft:bundle_contents" => {
            if depth >= MAX_CONTAINER_DEPTH {
                return Err(invalid("nested bundle contents forbidden"));
            }
            VerifiedComponent::BundleContents(read_stacks(r, depth)?)
        }
        "minecraft:writable_book_content" => {
            // `cya.f`: `ByteBufCodecs.list(100)` of `Filterable<String>(1024)`.
            // The page cap is the book's own (`MAX_BOOK_PAGES`), never the
            // shared `MAX_LIST_ENTRIES`: a 65..100 page vanilla book is legal.
            let count = r.read_count(MAX_BOOK_PAGES)?;
            let mut pages = Vec::with_capacity(r.bounded_capacity(count, 2));
            for _ in 0..count {
                let text = read_book_string(r, MAX_WRITABLE_BOOK_PAGE_CHARS)?;
                let filtered = if r.read_bool()? {
                    Some(read_book_string(r, MAX_WRITABLE_BOOK_PAGE_CHARS)?)
                } else {
                    None
                };
                pages.push(BookPage { text, filtered });
            }
            VerifiedComponent::WritableBookContent(pages)
        }
        "minecraft:written_book_content" => {
            // `cyb.j`: `Filterable<String>(32)` title, author string, generation
            // VarInt, `Filterable<Component>` pages, `resolved` flag.
            let title = read_book_string(r, MAX_WRITTEN_BOOK_TITLE_CHARS)?;
            let filtered_title = if r.read_bool()? {
                Some(read_book_string(r, MAX_WRITTEN_BOOK_TITLE_CHARS)?)
            } else {
                None
            };
            let author = read_book_string(r, MAX_WRITTEN_BOOK_AUTHOR_CHARS)?;
            let generation = read_enum(r, 3)?;
            let count = r.read_count(MAX_BOOK_PAGES)?;
            let mut pages = Vec::with_capacity(r.bounded_capacity(count, 2));
            for _ in 0..count {
                let text = read_text(r)?;
                let filtered = if r.read_bool()? {
                    Some(read_text(r)?)
                } else {
                    None
                };
                pages.push(WrittenPage { text, filtered });
            }
            VerifiedComponent::WrittenBookContent(WrittenBook {
                title,
                filtered_title,
                author,
                generation,
                pages,
                resolved: r.read_bool()?,
            })
        }
        "minecraft:trim" => VerifiedComponent::Trim(Trim {
            material: read_holder(r, read_trim_material)?,
            pattern: read_holder(r, read_trim_pattern)?,
            show_in_tooltip: r.read_bool()?,
        }),
        "minecraft:debug_stick_state" => {
            VerifiedComponent::DebugStickState(read_opaque_nbt(r, 10)?)
        }
        "minecraft:entity_data" => VerifiedComponent::EntityData(read_opaque_nbt(r, 10)?),
        "minecraft:bucket_entity_data" => {
            VerifiedComponent::BucketEntityData(read_opaque_nbt(r, 10)?)
        }
        "minecraft:block_entity_data" => {
            VerifiedComponent::BlockEntityData(read_opaque_nbt(r, 10)?)
        }
        "minecraft:jukebox_playable" => {
            let song = if r.read_bool()? {
                JukeboxSongRef::Holder(read_holder(r, read_jukebox_song)?)
            } else {
                JukeboxSongRef::Name(read_identifier(r)?)
            };
            VerifiedComponent::JukeboxPlayable(JukeboxPlayable {
                song,
                show_in_tooltip: r.read_bool()?,
            })
        }
        // `recipes` has no `networkSynchronized` codec: the value is the
        // anonymous tag `Codec.list(ResourceLocation.CODEC)` writes, whose
        // root is the list tag (`9`), not a compound.
        "minecraft:recipes" => VerifiedComponent::Recipes(read_opaque_nbt(r, 9)?),
        "minecraft:lodestone_tracker" => {
            let position = if r.read_bool()? {
                Some((read_identifier(r)?, r.read_position()?))
            } else {
                None
            };
            VerifiedComponent::LodestoneTracker(LodestoneTracker {
                position,
                tracked: r.read_bool()?,
            })
        }
        "minecraft:note_block_sound" => VerifiedComponent::NoteBlockSound(read_identifier(r)?),
        "minecraft:pot_decorations" => {
            let count = r.read_count(4)?;
            let ids = (0..count)
                .map(|_| positive_id(r))
                .collect::<Result<Vec<_>, _>>()?;
            VerifiedComponent::PotDecorations(ids)
        }
        "minecraft:bees" => VerifiedComponent::Bees(read_list(r, |r| {
            Ok(BeeData {
                nbt: read_opaque_nbt(r, 10)?,
                ticks_in_hive: positive_id(r)?,
                min_ticks_in_hive: positive_id(r)?,
            })
        })?),
        // `DataComponents.LOCK` carries the key text, so the jar writes a text
        // component: a `TAG_String` for plain text, `TAG_List` for an `extra`
        // array and `TAG_Compound` for a structured one. The payload stays
        // opaque here (it is re-emitted verbatim), so all three roots are
        // accepted instead of only the compound one — the jar writes
        // `08 00 04 "Megu"` for a plain `lock`, which a compound-only reader
        // would refuse even though vanilla produced it.
        "minecraft:lock" => VerifiedComponent::Lock(read_text_root(r)?),
        "minecraft:container_loot" => VerifiedComponent::ContainerLoot(read_opaque_nbt(r, 10)?),
        "minecraft:custom_name" => VerifiedComponent::CustomName(read_text(r)?),
        "minecraft:item_name" => VerifiedComponent::ItemName(read_text(r)?),
        // `cxp.d` is `COMPONENT.apply(ByteBufCodecs.list(256))`.
        "minecraft:lore" => {
            let count = r.read_count(MAX_LORE_LINES)?;
            let mut lines = Vec::with_capacity(count.min(MAX_LIST_ENTRIES));
            for _ in 0..count {
                lines.push(read_text(r)?);
            }
            VerifiedComponent::Lore(lines)
        }
        "minecraft:rarity" => {
            let rarity = positive_id(r)?;
            if rarity > 3 {
                return Err(invalid("invalid rarity"));
            }
            VerifiedComponent::Rarity(rarity as u8)
        }
        "minecraft:enchantments" => {
            let (entries, show_in_tooltip) = read_enchantments(r)?;
            VerifiedComponent::Enchantments {
                entries,
                show_in_tooltip,
            }
        }
        "minecraft:stored_enchantments" => {
            let (entries, show_in_tooltip) = read_enchantments(r)?;
            VerifiedComponent::StoredEnchantments {
                entries,
                show_in_tooltip,
            }
        }
        "minecraft:enchantment_glint_override" => {
            VerifiedComponent::EnchantmentGlintOverride(r.read_bool()?)
        }
        "minecraft:unbreakable" => VerifiedComponent::Unbreakable(r.read_bool()?),
        "minecraft:damage" => VerifiedComponent::Damage(positive_id(r)?),
        "minecraft:repair_cost" => VerifiedComponent::RepairCost(positive_id(r)?),
        "minecraft:dyed_color" => VerifiedComponent::DyedColor {
            rgb: r.read_u32()?,
            show_in_tooltip: r.read_bool()?,
        },
        "minecraft:base_color" => {
            let color = positive_id(r)?;
            if color > 15 {
                return Err(invalid("invalid dye color"));
            }
            VerifiedComponent::BaseColor(color as u8)
        }
        "minecraft:potion_contents" => {
            let potion = if r.read_bool()? {
                Some(positive_id(r)?)
            } else {
                None
            };
            let custom_color = if r.read_bool()? {
                Some(r.read_u32()?)
            } else {
                None
            };
            let effects = read_list(r, read_mob_effect)?;
            VerifiedComponent::PotionContents(PotionContents {
                potion,
                custom_color,
                effects,
            })
        }
        "minecraft:suspicious_stew_effects" => {
            VerifiedComponent::SuspiciousStewEffects(read_list(r, |r| {
                Ok((positive_id(r)?, positive_id(r)?))
            })?)
        }
        "minecraft:ominous_bottle_amplifier" => {
            let amplifier = positive_id(r)?;
            if amplifier > 4 {
                return Err(invalid("invalid ominous bottle amplifier"));
            }
            VerifiedComponent::OminousBottleAmplifier(amplifier)
        }
        "minecraft:fireworks" => {
            let flight_duration = positive_id(r)?;
            if flight_duration > 255 {
                return Err(invalid("invalid firework flight duration"));
            }
            let explosions = read_list(r, read_explosion)?;
            VerifiedComponent::Fireworks {
                flight_duration,
                explosions,
            }
        }
        "minecraft:firework_explosion" => VerifiedComponent::FireworkExplosion(read_explosion(r)?),
        "minecraft:banner_patterns" => VerifiedComponent::BannerPatterns(read_list(r, |r| {
            // `dpx.d = ByteBufCodecs.holder(BANNER_PATTERN, dpx.b)`: `0` is the
            // inline pattern and `id + 1` is the zero-based registry id.
            let pattern = match read_holder_tag(r)? {
                Some(id) => BannerPatternKind::Registry(id),
                None => BannerPatternKind::Inline {
                    asset_id: read_string(r)?,
                    translation_key: read_string(r)?,
                },
            };
            let color = positive_id(r)?;
            if color > 15 {
                return Err(invalid("invalid banner dye"));
            }
            Ok(BannerPattern {
                pattern,
                color: color as u8,
            })
        })?),
        "minecraft:hide_additional_tooltip" => VerifiedComponent::HideAdditionalTooltip,
        "minecraft:hide_tooltip" => VerifiedComponent::HideTooltip,
        "minecraft:instrument" => VerifiedComponent::Instrument(read_instrument(r)?),
        "minecraft:block_state" => {
            VerifiedComponent::BlockState(read_list(r, |r| Ok((read_string(r)?, read_string(r)?)))?)
        }
        "minecraft:profile" => {
            let name = if r.read_bool()? {
                Some(read_string(r)?)
            } else {
                None
            };
            let uuid = if r.read_bool()? {
                Some(r.read_uuid()?)
            } else {
                None
            };
            let properties = read_list(r, |r| {
                let name = read_string(r)?;
                let value = read_string(r)?;
                let signature = if r.read_bool()? {
                    Some(read_string(r)?)
                } else {
                    None
                };
                Ok(ProfileProperty {
                    name,
                    value,
                    signature,
                })
            })?;
            VerifiedComponent::Profile(Profile {
                name,
                uuid,
                properties,
            })
        }
        "minecraft:container" => {
            if depth >= MAX_CONTAINER_DEPTH {
                return Err(invalid("nested container forbidden"));
            }
            let count = r.read_count(MAX_CONTAINER_SLOTS)?;
            let mut stacks = Vec::with_capacity(r.bounded_capacity(count, 1));
            for _ in 0..count {
                stacks.push(read_stack(r, depth + 1)?);
            }
            VerifiedComponent::Container(stacks)
        }
        _ => return Err(invalid("unsupported component type")),
    })
}

/// Decode, sanitize, encode canonically, and retain components under both
/// per-component and aggregate budgets. Each rejected value is counted once.
pub fn sanitize_and_roundtrip_components(raw: &[RawComponent]) -> SanitizedComponents {
    let mut out = SanitizedComponents::default();
    let mut total = 0;
    let mut seen = HashSet::new();
    for component in raw {
        if !is_verified_component_type(component.type_id) {
            out.dropped_unknown += 1;
            // Modded/newer-pack component: keep the raw entry (bounded) so it
            // can be forwarded or re-encoded instead of vanishing. The bytes
            // are only available because the wire reader resolved the type
            // name through the registry and delimited the value already.
            if !seen.insert(component.type_id) {
                out.dropped_invalid += 1;
                continue;
            }
            if component.data.len() > MAX_COMPONENT_BYTES {
                out.dropped_oversized += 1;
                continue;
            }
            let size = component.data.len() + crate::wire::varint_len(component.type_id as i32);
            if total + size > MAX_STACK_COMPONENTS_BYTES
                || out.preserved_unknown.len() >= MAX_LIST_ENTRIES
            {
                out.dropped_oversized += 1;
                continue;
            }
            total += size;
            out.preserved_unknown.push(component.clone());
            continue;
        }
        if !seen.insert(component.type_id) {
            out.dropped_invalid += 1;
            continue;
        }
        if component.data.len() > MAX_COMPONENT_BYTES {
            out.dropped_oversized += 1;
            continue;
        }
        let encoded = VerifiedComponent::decode(component).and_then(|c| c.to_raw());
        match encoded {
            Ok(encoded) => {
                let size = encoded.data.len() + crate::wire::varint_len(encoded.type_id as i32);
                if encoded.data.len() > MAX_COMPONENT_BYTES
                    || total + size > MAX_STACK_COMPONENTS_BYTES
                    || out.kept >= MAX_LIST_ENTRIES
                {
                    out.dropped_oversized += 1;
                } else {
                    total += size;
                    out.kept += 1;
                    out.components.push(encoded);
                }
            }
            Err(ProtoError::LengthOutOfBounds { .. }) => out.dropped_oversized += 1,
            Err(_) => out.dropped_invalid += 1,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        component_byte_limit, plain_text_component, put_nbt_string,
        sanitize_and_roundtrip_components, writable_book_byte_limit, written_book_byte_limit,
        BannerPattern, BannerPatternKind, BlockPredicate, BlockProperty, BlockPropertyValue,
        BookPage, Food, FoodEffect, Holder, IdSet, Instrument, PotionContents, PotionEffect,
        SoundEvent, Trim, TrimMaterial, TrimPattern, VerifiedComponent, MAX_BOOK_PAGES,
        MAX_COMPONENT_BYTES, MAX_CONTAINER_SLOTS, MAX_LIST_ENTRIES, MAX_LORE_LINES,
        MAX_WRITABLE_BOOK_PAGE_CHARS, MAX_WRITTEN_BOOK_TITLE_CHARS,
    };
    use crate::codec::{ItemStack, RawComponent};
    use crate::data_v767::V767_COMPONENTS;
    use crate::wire::WireWriter;

    fn modded(id: u32, payload: &[u8]) -> RawComponent {
        RawComponent {
            type_id: id,
            data: payload.to_vec(),
        }
    }

    fn registered_id(name: &str) -> u32 {
        V767_COMPONENTS
            .iter()
            .position(|candidate| *candidate == name)
            .expect("component is registered in protocol 767") as u32
    }

    /// Anonymous network NBT (`0a` root, no root name) holding the decoration
    /// map entries `build` writes. This is the anonymous shape
    /// `megu_core::nbt_wire::write_unnamed` produces for 1.21.1 network NBT.
    fn decorations(build: impl FnOnce(&mut WireWriter)) -> Vec<u8> {
        let mut w = WireWriter::new();
        w.write_u8(10);
        build(&mut w);
        w.write_u8(0);
        w.into_vec()
    }

    fn decoration(w: &mut WireWriter, key: &str, fields: impl FnOnce(&mut WireWriter)) {
        w.write_u8(10);
        put_nbt_string(w, key);
        fields(w);
        w.write_u8(0);
    }

    fn field_string(w: &mut WireWriter, name: &str, value: &str) {
        w.write_u8(8);
        put_nbt_string(w, name);
        put_nbt_string(w, value);
    }

    fn field_byte(w: &mut WireWriter, name: &str, value: i8) {
        w.write_u8(1);
        put_nbt_string(w, name);
        w.write_i8(value);
    }

    fn field_double(w: &mut WireWriter, name: &str, value: f64) {
        w.write_u8(6);
        put_nbt_string(w, name);
        w.write_f64(value);
    }

    fn field_float(w: &mut WireWriter, name: &str, value: f32) {
        w.write_u8(5);
        put_nbt_string(w, name);
        w.write_f32(value);
    }

    /// The canonical shape vanilla writes for `MapDecorations.Entry.CODEC`.
    fn vanilla_entry(w: &mut WireWriter) {
        field_string(w, "type", "minecraft:frame");
        field_double(w, "x", 12.5);
        field_double(w, "z", -7.25);
        field_float(w, "rotation", 90.0);
    }

    #[test]
    fn unknown_component_ids_are_preserved_verbatim() {
        // A modded `data_component_type` (e.g. 10_000) is outside the typed
        // 767 set, but its registry-known payload bytes are already delimited
        // by the wire reader — preserve the whole entry instead of dropping it.
        let unknown = modded(10_000, &[0x01, 0x02, 0x03]);
        let sanitized = sanitize_and_roundtrip_components(std::slice::from_ref(&unknown));
        assert_eq!(sanitized.kept, 0);
        assert_eq!(sanitized.dropped_unknown, 1);
        assert_eq!(sanitized.preserved_unknown, vec![unknown]);
        assert_eq!(sanitized.dropped_oversized, 0);
        assert_eq!(sanitized.dropped_invalid, 0);
    }

    #[test]
    fn unknown_component_preservation_is_bounded() {
        // Oversized unknown payloads are rejected (counted, never silently
        // truncated).
        let oversized = modded(10_001, &vec![0u8; MAX_COMPONENT_BYTES + 1]);
        let sanitized = sanitize_and_roundtrip_components(&[oversized]);
        assert!(sanitized.preserved_unknown.is_empty());
        assert_eq!(sanitized.dropped_unknown, 1);
        assert_eq!(sanitized.dropped_oversized, 1);

        // Duplicate unknown ids are invalid (the wire form forbids them).
        let duplicate = modded(10_002, &[0]);
        let sanitized = sanitize_and_roundtrip_components(&[duplicate.clone(), duplicate.clone()]);
        assert_eq!(sanitized.preserved_unknown, vec![duplicate]);
        assert_eq!(sanitized.dropped_unknown, 2);
        assert_eq!(sanitized.dropped_invalid, 1);
    }

    #[test]
    fn unknown_components_share_the_stack_byte_budget() {
        // One full-size unknown fits the stack budget; the second would push
        // the patch past `MAX_STACK_COMPONENTS_BYTES` and is rejected by the
        // aggregate bound instead of overflowing it.
        let first = modded(20_001, &vec![7u8; MAX_COMPONENT_BYTES]);
        let second = modded(20_002, &vec![7u8; MAX_COMPONENT_BYTES]);
        let sanitized = sanitize_and_roundtrip_components(&[first.clone(), second]);
        assert_eq!(sanitized.preserved_unknown, vec![first]);
        assert_eq!(sanitized.dropped_oversized, 1);
    }

    #[test]
    fn preserved_unknown_list_count_is_capped() {
        let entries: Vec<RawComponent> = (0..=MAX_LIST_ENTRIES)
            .map(|index| modded(30_000 + index as u32, &[1]))
            .collect();
        let sanitized = sanitize_and_roundtrip_components(&entries);
        assert_eq!(sanitized.preserved_unknown.len(), MAX_LIST_ENTRIES);
        assert_eq!(sanitized.dropped_unknown, MAX_LIST_ENTRIES + 1);
        assert_eq!(sanitized.dropped_oversized, 1);
    }

    #[test]
    fn map_decorations_round_trip_the_vanilla_entry_shape() {
        // Vanilla writes `MapDecorations.Entry.CODEC` as a compound with a
        // String `type` (`holderByNameCodec`) and Double `x`/`z` plus Float
        // `rotation`. Both the decode and encode seams must accept it and keep
        // the payload byte-identical (the sanitizer re-encodes every component).
        let payload = decorations(|w| decoration(w, "frame-1", vanilla_entry));
        let id = registered_id("minecraft:map_decorations");
        let raw = modded(id, &payload);

        let component = VerifiedComponent::decode(&raw).expect("vanilla shape decodes");
        assert_eq!(
            component,
            VerifiedComponent::MapDecorations(payload.clone())
        );
        assert_eq!(component.to_raw().expect("re-encodes"), raw);

        let sanitized = sanitize_and_roundtrip_components(std::slice::from_ref(&raw));
        assert_eq!(sanitized.kept, 1);
        assert_eq!(sanitized.dropped_invalid, 0);
        assert_eq!(sanitized.components, vec![raw]);
    }

    #[test]
    fn map_decorations_accept_the_numeric_tags_vanilla_coerces() {
        // `Codec.DOUBLE.read`/`Codec.FLOAT.read` are
        // `ops.getNumberValue(..).map(Number::*Value)` and vanilla
        // `NbtOps.getNumberValue` accepts every `NumericTag`, so a decoration
        // that arrives with Byte coordinates is decodable vanilla data. Keeping
        // it is the faithful predicate; dropping it would delete a component
        // that vanilla keeps.
        let payload = decorations(|w| {
            decoration(w, "frame-1", |w| {
                field_string(w, "type", "minecraft:frame");
                field_byte(w, "x", 12);
                field_byte(w, "z", -7);
                field_byte(w, "rotation", 90);
            })
        });
        let raw = modded(registered_id("minecraft:map_decorations"), &payload);
        let sanitized = sanitize_and_roundtrip_components(std::slice::from_ref(&raw));
        assert_eq!(sanitized.kept, 1);
        assert_eq!(sanitized.dropped_invalid, 0);
        assert_eq!(sanitized.components, vec![raw]);
    }

    #[test]
    fn map_decorations_ignore_extra_entry_fields_like_the_record_codec() {
        // `RecordCodecBuilder` reads the four named fields and ignores the rest,
        // so an unknown extra key must not make the component unreadable.
        let payload = decorations(|w| {
            decoration(w, "frame-1", |w| {
                vanilla_entry(w);
                field_string(w, "unused", "ignored");
            })
        });
        let raw = modded(registered_id("minecraft:map_decorations"), &payload);
        let sanitized = sanitize_and_roundtrip_components(std::slice::from_ref(&raw));
        assert_eq!(sanitized.kept, 1);
        assert_eq!(sanitized.components, vec![raw]);
    }

    #[test]
    fn map_decorations_reject_entries_vanilla_cannot_decode() {
        let id = registered_id("minecraft:map_decorations");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "x is a string",
                decorations(|w| {
                    decoration(w, "frame-1", |w| {
                        field_string(w, "type", "minecraft:frame");
                        field_string(w, "x", "12.5");
                        field_double(w, "z", -7.25);
                        field_float(w, "rotation", 90.0);
                    })
                }),
            ),
            (
                "type is a byte",
                decorations(|w| {
                    decoration(w, "frame-1", |w| {
                        field_byte(w, "type", 1);
                        field_double(w, "x", 12.5);
                        field_double(w, "z", -7.25);
                        field_float(w, "rotation", 90.0);
                    })
                }),
            ),
            (
                "rotation is missing",
                decorations(|w| {
                    decoration(w, "frame-1", |w| {
                        field_string(w, "type", "minecraft:frame");
                        field_double(w, "x", 12.5);
                        field_double(w, "z", -7.25);
                    })
                }),
            ),
            (
                "type is missing",
                decorations(|w| {
                    decoration(w, "frame-1", |w| {
                        field_double(w, "x", 12.5);
                        field_double(w, "z", -7.25);
                        field_float(w, "rotation", 90.0);
                    })
                }),
            ),
            (
                "entry is not a compound",
                decorations(|w| {
                    w.write_u8(1);
                    put_nbt_string(w, "frame-1");
                    w.write_i8(1);
                }),
            ),
        ];
        for (what, payload) in cases {
            let raw = modded(id, &payload);
            assert!(
                VerifiedComponent::decode(&raw).is_err(),
                "{what}: decode must reject"
            );
            // The encode seam validates the same schema, so a fabricated value
            // cannot reach the wire either.
            assert!(
                VerifiedComponent::MapDecorations(payload.clone())
                    .to_raw()
                    .is_err(),
                "{what}: encode must reject"
            );
            let sanitized = sanitize_and_roundtrip_components(std::slice::from_ref(&raw));
            assert_eq!(sanitized.kept, 0, "{what}: must not be kept");
            assert_eq!(sanitized.dropped_invalid, 1, "{what}: counts as invalid");
        }
    }

    /// Vanilla 1.21.1 `FoodProperties.DIRECT_STREAM_CODEC` (`cpr.b`):
    /// `(VarInt nutrition, FLOAT saturation, BOOL canAlwaysEat, FLOAT
    /// eatSeconds, OPTIONAL ItemStack usingConvertsTo, LIST Effect)`, where
    /// `Effect` (`cpr$b`) is `(MobEffectInstance, FLOAT probability)`.
    #[test]
    fn food_wire_matches_the_vanilla_six_field_composite() {
        let mut w = WireWriter::new();
        w.write_varint(4); // nutrition
        w.write_f32(0.5); // saturation
        w.write_bool(true); // canAlwaysEat
        w.write_f32(1.6); // eatSeconds
        w.write_bool(true); // usingConvertsTo presence
        w.write_varint(1); // stack count
        w.write_varint(1); // item id
        w.write_varint(0); // added components
        w.write_varint(0); // removed components
        w.write_varint(1); // one possible effect
        w.write_varint(2); // effect registry id
        w.write_varint(1); // amplifier
        w.write_varint(100); // duration
        w.write_bool(false); // ambient
        w.write_bool(true); // show particles
        w.write_bool(true); // show icon
        w.write_bool(false); // hidden details
        w.write_f32(0.25); // probability
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:food"), &payload);
        let value = VerifiedComponent::Food(Food {
            nutrition: 4,
            saturation: 0.5,
            can_always_eat: true,
            seconds_to_eat: 1.6,
            converts_to: Some(ItemStack {
                item_id: 1,
                count: 1,
                added: vec![],
                removed: vec![],
            }),
            effects: vec![FoodEffect {
                effect: PotionEffect {
                    id: 2,
                    amplifier: 1,
                    duration: 100,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    hidden: None,
                },
                probability: 0.25,
            }],
        });
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);

        // The presence bool is part of the shape: the pre-fix encoding that
        // wrote the stack directly cannot decode to the same value.
        let mut legacy = payload.clone();
        legacy.remove(10);
        assert!(VerifiedComponent::decode(&modded(raw.type_id, &legacy))
            .map(|decoded| decoded != value)
            .unwrap_or(true));
    }

    #[test]
    fn food_without_using_converts_to_round_trips_the_absent_branch() {
        let mut w = WireWriter::new();
        w.write_varint(1); // nutrition
        w.write_f32(0.0); // saturation
        w.write_bool(false); // canAlwaysEat
        w.write_f32(1.0); // eatSeconds
        w.write_bool(false); // no converting stack
        w.write_varint(0); // no effects
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:food"), &payload);
        let value = VerifiedComponent::Food(Food {
            nutrition: 1,
            saturation: 0.0,
            can_always_eat: false,
            seconds_to_eat: 1.0,
            converts_to: None,
            effects: vec![],
        });
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);
    }

    /// `PotionContents` (`cwu`) is a 3-field record; the invented trailing
    /// `customName` field must not come back.
    #[test]
    fn potion_contents_is_the_vanilla_three_field_record() {
        let mut w = WireWriter::new();
        w.write_bool(true); // potion presence
        w.write_varint(2); // potion id
        w.write_bool(false); // colour presence
        w.write_varint(0); // no effects
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:potion_contents"), &payload);
        let value = VerifiedComponent::PotionContents(PotionContents {
            potion: Some(2),
            custom_color: None,
            effects: vec![],
        });
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);

        let mut legacy = payload.clone();
        legacy.push(0);
        assert!(VerifiedComponent::decode(&modded(raw.type_id, &legacy)).is_err());
    }

    /// `Instrument` (`cui`) is `(Holder<SoundEvent>, int useDuration, float
    /// range)` with `cui.d = ByteBufCodecs.holder(INSTRUMENT, cui.b)`.
    #[test]
    fn instrument_inline_is_sound_holder_use_duration_and_range() {
        let mut w = WireWriter::new();
        w.write_varint(0); // instrument holder tag: inline
        w.write_varint(0); // sound holder tag: inline
        w.write_string("minecraft:item.goat_horn.sound.0");
        w.write_bool(false); // no fixed range
        w.write_varint(7); // useDuration (VarInt)
        w.write_f32(256.0); // range
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:instrument"), &payload);
        let value = VerifiedComponent::Instrument(Instrument::Inline {
            sound: Holder::Inline(SoundEvent {
                name: "minecraft:item.goat_horn.sound.0".to_owned(),
                fixed_range: None,
            }),
            use_duration: 7,
            range: 256.0,
        });
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);

        // A trailing description tag is the pre-fix shape, not vanilla data.
        let mut legacy = payload.clone();
        legacy.extend_from_slice(&[8, 0, 1, b'x']);
        assert!(VerifiedComponent::decode(&modded(raw.type_id, &legacy)).is_err());
    }

    #[test]
    fn instrument_registry_ids_are_encoded_as_id_plus_one() {
        let mut w = WireWriter::new();
        w.write_varint(4); // registry id 3
        let raw = modded(registered_id("minecraft:instrument"), &w.into_vec());
        let value = VerifiedComponent::Instrument(Instrument::Registry(3));
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);
    }

    /// `TrimMaterial` (`cwy`) is the 5-field record `(assetName,
    /// Holder<Item> ingredient, float itemModelIndex,
    /// Map<Holder<ArmorMaterial>, String> overrides, Component description)`.
    #[test]
    fn trim_material_is_the_vanilla_five_field_record() {
        let description = plain_text_component("Quartz").unwrap();
        let mut w = WireWriter::new();
        w.write_varint(0); // Trim material holder tag: inline
        w.write_string("quartz"); // assetName
        w.write_varint(1); // ingredient item id
        w.write_f32(0.5); // itemModelIndex
        w.write_varint(1); // one override
        w.write_varint(2); // armour material registry id
        w.write_string("iron"); // override asset name
        w.raw(&description); // description component
        w.write_varint(0); // Trim pattern holder tag: inline
        w.write_string("minecraft:spire"); // assetId
        w.write_varint(1); // template item id
        w.raw(&description); // description component
        w.write_bool(false); // decal
        w.write_bool(true); // showInTooltip
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:trim"), &payload);
        let value = VerifiedComponent::Trim(Trim {
            material: Holder::Inline(TrimMaterial {
                asset_name: "quartz".to_owned(),
                ingredient: 1,
                item_model_index: 0.5,
                overrides: vec![(2, "iron".to_owned())],
                description: description.clone(),
            }),
            pattern: Holder::Inline(TrimPattern {
                asset_id: "minecraft:spire".to_owned(),
                template: 1,
                description,
                decal: false,
            }),
            show_in_tooltip: true,
        });
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);
    }

    /// `minecraft:recipes` is `Codec.list(ResourceLocation.CODEC)` with no
    /// `networkSynchronized` codec, so the value is an anonymous `TAG_List`.
    #[test]
    fn recipes_root_is_the_list_tag_vanilla_writes() {
        let mut w = WireWriter::new();
        w.write_u8(9); // root TAG_List
        w.write_u8(8); // element TAG_String
        w.write_i32(1);
        put_nbt_string(&mut w, "minecraft:stick");
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:recipes"), &payload);
        let value = VerifiedComponent::Recipes(payload);
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);

        // A compound root is a different component's shape, not `recipes`.
        assert!(VerifiedComponent::Recipes(vec![10, 0]).to_raw().is_err());
    }

    /// `AdventureModePredicate` (`aw.b`) wraps every member in
    /// `ByteBufCodecs.optional()`; `RangedMatcher` (`eb$d`) is
    /// `(Optional<String> min, Optional<String> max)`.
    #[test]
    fn predicate_nbt_and_range_bounds_use_presence_bools() {
        let nbt = vec![10, 0];
        let mut w = WireWriter::new();
        w.write_varint(1); // one predicate
        w.write_bool(false); // no blocks
        w.write_bool(true); // properties present
        w.write_varint(1); // one property
        w.write_string("age");
        w.write_bool(false); // RangedMatcher, not ExactMatcher
        w.write_bool(true); // min present
        w.write_string("1");
        w.write_bool(false); // max absent
        w.write_bool(true); // nbt present
        w.raw(&nbt);
        w.write_bool(true); // showInTooltip
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:can_place_on"), &payload);
        let value = VerifiedComponent::CanPlaceOn {
            predicates: vec![BlockPredicate {
                blocks: None,
                properties: Some(vec![BlockProperty {
                    name: "age".to_owned(),
                    value: BlockPropertyValue::Range {
                        min: Some("1".to_owned()),
                        max: None,
                    },
                }]),
                nbt: Some(nbt),
            }],
            show_in_tooltip: true,
        };
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);
    }

    #[test]
    fn predicate_exact_property_and_tag_id_set_round_trip() {
        let mut w = WireWriter::new();
        w.write_varint(1); // one predicate
        w.write_bool(true); // blocks present
        w.write_varint(0); // holder set: tag
        w.write_string("minecraft:stone_bricks");
        w.write_bool(true); // properties present
        w.write_varint(1); // one property
        w.write_string("facing");
        w.write_bool(true); // ExactMatcher
        w.write_string("north");
        w.write_bool(false); // no nbt
        w.write_bool(false); // showInTooltip
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:can_break"), &payload);
        let value = VerifiedComponent::CanBreak {
            predicates: vec![BlockPredicate {
                blocks: Some(IdSet::Tag("minecraft:stone_bricks".to_owned())),
                properties: Some(vec![BlockProperty {
                    name: "facing".to_owned(),
                    value: BlockPropertyValue::Exact("north".to_owned()),
                }]),
                nbt: None,
            }],
            show_in_tooltip: false,
        };
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);

        // The pre-fix sentinel form wrote the compound tag where the presence
        // bool belongs, which is not a boolean byte.
        let mut legacy = payload.clone();
        let idx = legacy.len() - 2;
        legacy[idx] = 10;
        assert!(VerifiedComponent::decode(&modded(raw.type_id, &legacy)).is_err());
    }

    /// `BannerPattern.pattern` uses `dpx.d = ByteBufCodecs.holder(
    /// BANNER_PATTERN, dpx.b)`, so a registry pattern is `id + 1`.
    #[test]
    fn banner_pattern_registry_ids_are_encoded_as_id_plus_one() {
        let mut w = WireWriter::new();
        w.write_varint(2); // two patterns
        w.write_varint(1); // registry id 0
        w.write_varint(5); // DyeColor
        w.write_varint(6); // registry id 5
        w.write_varint(9); // DyeColor
        let payload = w.into_vec();
        let raw = modded(registered_id("minecraft:banner_patterns"), &payload);
        let value = VerifiedComponent::BannerPatterns(vec![
            BannerPattern {
                pattern: BannerPatternKind::Registry(0),
                color: 5,
            },
            BannerPattern {
                pattern: BannerPatternKind::Registry(5),
                color: 9,
            },
        ]);
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        assert_eq!(value.to_raw().unwrap(), raw);
    }

    #[test]
    fn container_and_lore_accept_the_vanilla_256_entry_caps() {
        assert_eq!(MAX_CONTAINER_SLOTS, 256);
        assert_eq!(MAX_LORE_LINES, 256);

        let container = VerifiedComponent::Container(vec![ItemStack::empty(); MAX_CONTAINER_SLOTS]);
        let raw = container.to_raw().expect("256 slots is vanilla-legal");
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), container);
        assert!(
            VerifiedComponent::Container(vec![ItemStack::empty(); MAX_CONTAINER_SLOTS + 1])
                .to_raw()
                .is_err()
        );

        let lines = vec![vec![0u8]; MAX_LORE_LINES];
        let lore = VerifiedComponent::Lore(lines.clone());
        let raw = lore.to_raw().expect("256 lines is vanilla-legal");
        assert_eq!(VerifiedComponent::decode(&raw).unwrap(), lore);
        let mut too_many = lines;
        too_many.push(vec![0]);
        assert!(VerifiedComponent::Lore(too_many).to_raw().is_err());
    }

    #[test]
    fn charged_projectiles_and_bundle_contents_have_no_vanilla_entry_cap() {
        // `cxg.c` and `cxf.c` are `OPTIONAL_STREAM_CODEC.apply(
        // ByteBufCodecs.list())` with no entry cap, so 65 entries must be
        // accepted (the removed `MAX_CHARGED_PROJECTILES = 3` rejected 4).
        for value in [
            VerifiedComponent::ChargedProjectiles(vec![ItemStack::empty(); MAX_LIST_ENTRIES + 1]),
            VerifiedComponent::BundleContents(vec![ItemStack::empty(); MAX_LIST_ENTRIES + 1]),
        ] {
            let raw = value.to_raw().expect("vanilla list has no entry cap");
            assert_eq!(VerifiedComponent::decode(&raw).unwrap(), value);
        }

        // The component byte budget still bounds the list, because every entry
        // costs at least one byte.
        assert!(VerifiedComponent::ChargedProjectiles(vec![
            ItemStack::empty();
            MAX_COMPONENT_BYTES + 1
        ])
        .to_raw()
        .is_err());
    }

    /// One `minecraft:writable_book_content` payload as `cya.f` writes it:
    /// page count, then one `Filterable<String>` per page.
    fn writable_book_payload(pages: &[String]) -> Vec<u8> {
        let mut w = WireWriter::new();
        w.write_varint(pages.len() as i32);
        for page in pages {
            w.write_string(page);
            w.write_bool(false);
        }
        w.into_vec()
    }

    /// A page of exactly `MAX_WRITABLE_BOOK_PAGE_CHARS` UTF-16 units, the
    /// longest page `cya.f`'s `ByteBufCodecs.stringUtf8(1024)` can carry.
    fn full_page(index: usize) -> String {
        let prefix = format!("{index:04}");
        format!(
            "{prefix}{}",
            "x".repeat(MAX_WRITABLE_BOOK_PAGE_CHARS - prefix.len())
        )
    }

    #[test]
    fn writable_book_content_accepts_every_vanilla_page() {
        // Vanilla's three owners agree on 100 pages (`cya.c`, the canonical
        // constructor, `ByteBufCodecs.list(100)`), so a 100-page book is legal
        // wire data. The previous shared `MAX_LIST_ENTRIES` cap (64) failed the
        // whole component at page 65 and the book rendered empty.
        let pages: Vec<String> = (0..MAX_BOOK_PAGES).map(full_page).collect();
        let payload = writable_book_payload(&pages);
        assert!(
            payload.len() > MAX_COMPONENT_BYTES,
            "a full vanilla book ({} bytes) must exceed the shared component budget",
            payload.len()
        );
        let id = registered_id("minecraft:writable_book_content");
        let raw = modded(id, &payload);

        let component = VerifiedComponent::decode(&raw).expect("100 vanilla pages decode");
        let VerifiedComponent::WritableBookContent(decoded) = &component else {
            panic!("writable_book_content decoded to the wrong variant");
        };
        assert_eq!(decoded.len(), MAX_BOOK_PAGES);
        assert_eq!(decoded[0].text, pages[0]);
        assert_eq!(decoded[MAX_BOOK_PAGES - 1].text, pages[MAX_BOOK_PAGES - 1]);
        assert_eq!(component.to_raw().expect("re-encodes"), raw);
        assert_eq!(component_byte_limit(id), writable_book_byte_limit());
    }

    #[test]
    fn writable_book_content_rejects_page_101() {
        let pages = vec!["ok".to_string(); MAX_BOOK_PAGES + 1];
        let payload = writable_book_payload(&pages);
        let raw = modded(registered_id("minecraft:writable_book_content"), &payload);
        assert!(VerifiedComponent::decode(&raw).is_err());

        // The encode seam rejects it before allocating the same payload.
        let too_many = vec![
            BookPage {
                text: "ok".into(),
                filtered: None,
            };
            MAX_BOOK_PAGES + 1
        ];
        assert!(VerifiedComponent::WritableBookContent(too_many)
            .to_raw()
            .is_err());
    }

    #[test]
    fn written_book_content_accepts_every_vanilla_page() {
        // `cyb.j`: `Filterable<String>(32)` title, author, generation VarInt,
        // `Filterable<Component>` pages, `resolved`.
        let mut w = WireWriter::new();
        w.write_string(&"t".repeat(MAX_WRITTEN_BOOK_TITLE_CHARS));
        w.write_bool(false);
        w.write_string("Megu");
        w.write_varint(0);
        w.write_varint(MAX_BOOK_PAGES as i32);
        for _ in 0..MAX_BOOK_PAGES {
            w.write_u8(8);
            put_nbt_string(&mut w, &"p".repeat(512));
            w.write_bool(false);
        }
        w.write_bool(true);
        let payload = w.into_vec();
        assert!(
            payload.len() > MAX_COMPONENT_BYTES,
            "a full written book ({} bytes) must exceed the shared component budget",
            payload.len()
        );

        let id = registered_id("minecraft:written_book_content");
        let raw = modded(id, &payload);
        let component = VerifiedComponent::decode(&raw).expect("100 written pages decode");
        let VerifiedComponent::WrittenBookContent(book) = &component else {
            panic!("written_book_content decoded to the wrong variant");
        };
        assert_eq!(book.pages.len(), MAX_BOOK_PAGES);
        assert!(book.resolved);
        assert_eq!(component.to_raw().expect("re-encodes"), raw);
    }

    #[test]
    fn written_book_title_uses_the_vanilla_32_unit_cap() {
        let mut w = WireWriter::new();
        w.write_string(&"t".repeat(MAX_WRITTEN_BOOK_TITLE_CHARS + 1));
        w.write_bool(false);
        w.write_string("Megu");
        w.write_varint(0);
        w.write_varint(0);
        w.write_bool(false);
        let raw = modded(
            registered_id("minecraft:written_book_content"),
            &w.into_vec(),
        );
        assert!(VerifiedComponent::decode(&raw).is_err());

        // The same title is rejected on the encode seam.
        assert!(VerifiedComponent::WrittenBookContent(super::WrittenBook {
            title: "t".repeat(MAX_WRITTEN_BOOK_TITLE_CHARS + 1),
            filtered_title: None,
            author: "Megu".into(),
            generation: 0,
            pages: Vec::new(),
            resolved: false,
        })
        .to_raw()
        .is_err());
    }

    #[test]
    fn component_byte_limit_is_derived_per_component() {
        // Books get the budget their vanilla 100-page shape needs; every other
        // component keeps the shared allocation guard.
        assert_eq!(
            component_byte_limit(registered_id("minecraft:max_stack_size")),
            MAX_COMPONENT_BYTES
        );
        assert_eq!(
            component_byte_limit(registered_id("minecraft:writable_book_content")),
            writable_book_byte_limit()
        );
        assert_eq!(
            component_byte_limit(registered_id("minecraft:written_book_content")),
            written_book_byte_limit()
        );
        assert!(writable_book_byte_limit() > MAX_COMPONENT_BYTES);
        assert!(written_book_byte_limit() > MAX_COMPONENT_BYTES);
        // The book budget is exactly `MAX_BOOK_PAGES` page budgets, so a future
        // page-cap regression moves both numbers together.
        assert_eq!(
            writable_book_byte_limit(),
            5 + MAX_BOOK_PAGES * (5 + MAX_WRITABLE_BOOK_PAGE_CHARS * 4 + 1)
        );
        // Unknown (modded) ids resolve to the shared guard.
        assert_eq!(component_byte_limit(10_000), MAX_COMPONENT_BYTES);
    }

    #[test]
    fn potion_and_food_effects_accept_infinite_duration_and_reject_below_minus_one() {
        let infinite_effect = PotionEffect {
            id: 1,
            amplifier: 0,
            duration: -1,
            ambient: false,
            show_particles: true,
            show_icon: true,
            hidden: Some(Box::new(super::PotionEffectDetails {
                amplifier: 0,
                duration: -1,
                ambient: true,
                show_particles: false,
                show_icon: false,
                hidden: None,
            })),
        };
        let potion = VerifiedComponent::PotionContents(PotionContents {
            potion: None,
            custom_color: None,
            effects: vec![infinite_effect.clone()],
        });
        let raw_potion = potion.to_raw().expect("infinite duration potion encodes");
        assert_eq!(
            VerifiedComponent::decode(&raw_potion).expect("infinite duration potion decodes"),
            potion
        );

        let food = VerifiedComponent::Food(Food {
            nutrition: 4,
            saturation: 1.0,
            can_always_eat: true,
            seconds_to_eat: 1.6,
            converts_to: None,
            effects: vec![FoodEffect {
                effect: infinite_effect,
                probability: 1.0,
            }],
        });
        let raw_food = food.to_raw().expect("infinite duration food encodes");
        assert_eq!(
            VerifiedComponent::decode(&raw_food).expect("infinite duration food decodes"),
            food
        );

        let mut bad_wire = WireWriter::new();
        bad_wire.write_bool(false); // no potion
        bad_wire.write_bool(false); // no custom color
        bad_wire.write_varint(1); // 1 effect
        bad_wire.write_varint(1); // id
        bad_wire.write_varint(0); // amplifier
        bad_wire.write_varint(-2); // invalid duration < -1
        bad_wire.write_bool(false);
        bad_wire.write_bool(true);
        bad_wire.write_bool(true);
        bad_wire.write_bool(false);
        let bad_raw = modded(
            registered_id("minecraft:potion_contents"),
            &bad_wire.into_vec(),
        );
        assert!(VerifiedComponent::decode(&bad_raw).is_err());
    }

    #[test]
    fn custom_model_data_and_map_id_roundtrip_negative_varints() {
        for value in [i32::MIN, -42, -1, 0, 1, i32::MAX] {
            let cmd = VerifiedComponent::CustomModelData(value);
            let raw_cmd = cmd.to_raw().expect("custom_model_data encodes");
            assert_eq!(
                VerifiedComponent::decode(&raw_cmd).expect("custom_model_data decodes"),
                cmd
            );

            let map = VerifiedComponent::MapId(value);
            let raw_map = map.to_raw().expect("map_id encodes");
            assert_eq!(
                VerifiedComponent::decode(&raw_map).expect("map_id decodes"),
                map
            );
        }
    }
}
