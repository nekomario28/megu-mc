// SPDX-License-Identifier: LGPL-3.0-or-later
// Phase P3-C core: recipe-book state + `/recipe` engine, player statistics, and
// the tab-list header/footer packet. Every wire layout below was verified
// against the 1.21.1 (protocol 767) server jar:
//
//   S2C 0x41 ClientboundRecipePacket          action VarInt (INIT/ADD/REMOVE) +
//                                             RecipeBookSettings (8 bools in
//                                             RecipeBookType order) + recipes +
//                                             toHighlight on INIT
//   S2C 0x77 ClientboundUpdateRecipesPacket   count VarInt + RecipeHolder
//                                             entries: id ResourceLocation +
//                                             serializer registry id VarInt +
//                                             serializer payload
//   C2S 0x28 ServerboundRecipeBookChangeSettingsPacket  bookType VarInt +
//                                             bookOpen bool + filter bool
//   C2S 0x29 ServerboundRecipeBookSeenRecipePacket      recipeId ResourceLocation
//   C2S 0x22 ServerboundPlaceRecipePacket     containerId i8 + recipeId + makeAll
//   S2C 0x04 ClientboundAwardStatsPacket      count VarInt + (statType, stat,
//                                             value) VarInt triples
//   S2C 0x6d ClientboundTabListPacket         header + footer, each an anonymous
//                                             NBT text component
//
// Item stacks ride the 767 `cuq.i`/`cuq.h` codecs: count VarInt, and for
// non-empty stacks the item id VarInt followed by the component patch (added
// count, removed count, entries). Component values are type-keyed blobs; the
// decoder only accepts the empty patch form vanilla ingredients/results use.
pub(crate) use super::*;
// ---------------------------------------------------------------------------
// small wire helpers (rbs_-prefixed to stay out of the other lanes' namespace)
// ---------------------------------------------------------------------------

/// Vanilla `Utf8String` caps at 32767 chars; cap raw bytes a little above the
/// worst UTF-8 expansion so a malformed length prefix cannot force a big Vec.
const RBS_MAX_STRING_BYTES: usize = 0x20000;

pub(crate) fn rbs_read_str(b: &mut &[u8]) -> Option<String> {
    let n = read_varint(b)?;
    if n < 0 || n as usize > RBS_MAX_STRING_BYTES || n as usize > b.len() {
        return None;
    }
    let (head, tail) = b.split_at(n as usize);
    *b = tail;
    String::from_utf8(head.to_vec()).ok()
}

fn rbs_write_str_list(out: &mut Vec<u8>, ids: &[String]) {
    write_varint(out, ids.len() as i64);
    for id in ids {
        write_str(out, id);
    }
}

#[cfg(test)]
fn rbs_read_str_list(b: &mut &[u8]) -> Option<Vec<String>> {
    let n = read_protocol_i32(b)?;
    if n < 0 {
        return None;
    }
    let mut v = Vec::with_capacity((n as usize).min(1024));
    for _ in 0..n {
        v.push(rbs_read_str(b)?);
    }
    Some(v)
}

fn rbs_read_bool(b: &mut &[u8]) -> Option<bool> {
    let (&x, tail) = b.split_first()?;
    *b = tail;
    Some(x != 0)
}

// ---------------------------------------------------------------------------
// recipe book state: PlayerRecipeBook + the 0x41 packet
// ---------------------------------------------------------------------------

/// `crj` RecipeBookType order on the wire (C2S 0x28 `bookId` and the 0x41
/// settings block iterate this order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RecipeBookCategory {
    Crafting = 0,
    Furnace = 1,
    BlastFurnace = 2,
    Smoker = 3,
}

impl RecipeBookCategory {
    pub(crate) const ALL: [Self; 4] = [
        Self::Crafting,
        Self::Furnace,
        Self::BlastFurnace,
        Self::Smoker,
    ];

    pub(crate) fn id(self) -> i32 {
        self as i32
    }

    pub(crate) fn from_id(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Crafting),
            1 => Some(Self::Furnace),
            2 => Some(Self::BlastFurnace),
            3 => Some(Self::Smoker),
            _ => None,
        }
    }
}

/// `avt$a` — per-page recipe-book toggles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RecipeBookPageSettings {
    pub(crate) gui_open: bool,
    pub(crate) filtering_craftable: bool,
}

/// `avt` RecipeBookSettings: one (open, filter) pair per book page, written as
/// eight booleans in `RecipeBookCategory::ALL` order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RecipeBookSettings {
    pub(crate) pages: [RecipeBookPageSettings; 4],
}

impl RecipeBookSettings {
    #[cfg(test)]
    pub(crate) fn page(&self, cat: RecipeBookCategory) -> RecipeBookPageSettings {
        self.pages[cat.id() as usize]
    }

    pub(crate) fn set(&mut self, cat: RecipeBookCategory, gui_open: bool, filtering_craftable: bool) {
        self.pages[cat.id() as usize] = RecipeBookPageSettings {
            gui_open,
            filtering_craftable,
        };
    }

    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        for p in &self.pages {
            out.push(p.gui_open as u8);
            out.push(p.filtering_craftable as u8);
        }
    }

    #[cfg(test)]
    pub(crate) fn decode(b: &mut &[u8]) -> Option<Self> {
        let mut s = Self::default();
        for page in &mut s.pages {
            page.gui_open = rbs_read_bool(b)?;
            page.filtering_craftable = rbs_read_bool(b)?;
        }
        Some(s)
    }
}

/// A player's recipe-book state: `unlocked` is vanilla's `known` set and
/// `displayed` is the set the client highlights as new (INIT `to_highlight`),
/// cleared when the book sees the recipe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlayerRecipeBook {
    pub(crate) unlocked: std::collections::BTreeSet<String>,
    pub(crate) displayed: std::collections::BTreeSet<String>,
    pub(crate) settings: RecipeBookSettings,
}

impl PlayerRecipeBook {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_unlocked(&self, recipe_id: &str) -> bool {
        self.unlocked.contains(recipe_id)
    }

    /// `ServerRecipeBook.add` + `addHighlight` for a freshly granted recipe:
    /// it shows up as new until the book sees it.
    fn unlock(&mut self, recipe_id: &str) -> bool {
        if !self.unlocked.insert(recipe_id.to_string()) {
            return false;
        }
        self.displayed.insert(recipe_id.to_string());
        true
    }

    pub(crate) fn revoke(&mut self, recipe_id: &str) -> bool {
        self.displayed.remove(recipe_id);
        self.unlocked.remove(recipe_id)
    }

    /// C2S 0x29 (`ServerboundRecipeBookSeenRecipePacket`): the client opened the
    /// recipe in a book, so it stops being highlighted.
    pub(crate) fn seen_recipe(&mut self, recipe_id: &str) {
        self.displayed.remove(recipe_id);
    }

    /// C2S 0x28 (`ServerboundRecipeBookChangeSettingsPacket`): per-page toggles.
    pub(crate) fn apply_book_settings(
        &mut self,
        category: RecipeBookCategory,
        book_open: bool,
        filter_active: bool,
    ) {
        self.settings.set(category, book_open, filter_active);
    }

    pub(crate) fn to_highlight(&self) -> Vec<String> {
        self.displayed.iter().cloned().collect()
    }
}

/// `aee$a` ClientboundRecipePacket.State.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecipeBookAction {
    Init = 0,
    Add = 1,
    Remove = 2,
}

impl RecipeBookAction {
    pub(crate) fn id(self) -> i32 {
        self as i32
    }

    #[cfg(test)]
    pub(crate) fn from_id(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Init),
            1 => Some(Self::Add),
            2 => Some(Self::Remove),
            _ => None,
        }
    }
}

/// S2C 0x41 `ClientboundRecipePacket` payload (packet id prefix not included;
/// the send path wraps it as usual).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateRecipesBook {
    pub(crate) action: RecipeBookAction,
    pub(crate) settings: RecipeBookSettings,
    pub(crate) recipes: Vec<String>,
    /// Wire-valid only for `Init` — vanilla reads the field for no other state.
    pub(crate) to_highlight: Vec<String>,
}

pub(crate) fn encode_update_recipes_book(p: &UpdateRecipesBook) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, p.action.id() as i64);
    p.settings.encode(&mut out);
    rbs_write_str_list(&mut out, &p.recipes);
    if p.action == RecipeBookAction::Init {
        rbs_write_str_list(&mut out, &p.to_highlight);
    }
    out
}

#[cfg(test)]
fn decode_update_recipes_book(b: &mut &[u8]) -> Option<UpdateRecipesBook> {
    let action = RecipeBookAction::from_id(read_protocol_i32(b)?)?;
    let settings = RecipeBookSettings::decode(b)?;
    let recipes = rbs_read_str_list(b)?;
    let to_highlight = if action == RecipeBookAction::Init {
        rbs_read_str_list(b)?
    } else {
        Vec::new()
    };
    Some(UpdateRecipesBook {
        action,
        settings,
        recipes,
        to_highlight,
    })
}

// ---------------------------------------------------------------------------
// recipe-book C2S packets
// ---------------------------------------------------------------------------

/// C2S 0x28 `ServerboundRecipeBookChangeSettingsPacket`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecipeBookChangeSettings {
    pub(crate) book_type: RecipeBookCategory,
    pub(crate) book_open: bool,
    pub(crate) filter_active: bool,
}

pub(crate) fn decode_recipe_book_change_settings(b: &mut &[u8]) -> Option<RecipeBookChangeSettings> {
    let s = RecipeBookChangeSettings {
        book_type: RecipeBookCategory::from_id(read_protocol_i32(b)?)?,
        book_open: rbs_read_bool(b)?,
        filter_active: rbs_read_bool(b)?,
    };
    if !b.is_empty() {
        return None;
    }
    Some(s)
}

#[cfg(test)]
fn encode_recipe_book_change_settings(s: &RecipeBookChangeSettings) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, s.book_type.id() as i64);
    out.push(s.book_open as u8);
    out.push(s.filter_active as u8);
    out
}

/// C2S 0x29 `ServerboundRecipeBookSeenRecipePacket`: a single ResourceLocation.
pub(crate) fn decode_recipe_book_seen_recipe(b: &mut &[u8]) -> Option<String> {
    let id = rbs_read_str(b)?;
    if !b.is_empty() {
        return None;
    }
    Some(id)
}

#[cfg(test)]
fn encode_recipe_book_seen_recipe(recipe_id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write_str(&mut out, recipe_id);
    out
}

/// C2S 0x22 `ServerboundPlaceRecipePacket`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlaceRecipe {
    pub(crate) window_id: i8,
    pub(crate) recipe_id: String,
    pub(crate) make_all: bool,
}

pub(crate) fn decode_place_recipe(b: &mut &[u8]) -> Option<PlaceRecipe> {
    let (&w, tail) = b.split_first()?;
    *b = tail;
    let p = PlaceRecipe {
        window_id: w as i8,
        recipe_id: rbs_read_str(b)?,
        make_all: rbs_read_bool(b)?,
    };
    if !b.is_empty() {
        return None;
    }
    Some(p)
}

// ---------------------------------------------------------------------------
// `/recipe` command engine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RecipeCommandVerb {
    Give,
    Take,
}

/// The applied delta and the `0x41` payloads to send to the target player(s).
/// `changed` is the exact set of recipe ids whose state flipped (sorted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecipeCommandOutcome {
    pub(crate) changed: Vec<String>,
    pub(crate) packets: Vec<Vec<u8>>,
}

/// `/recipe <give|take> <targets> <recipe|*>` applied to one target's book.
/// `universe` is every recipe id the server's recipe manager knows; `target` is
/// a single recipe id or `*`. Returns `None` when a single recipe id is not in
/// `universe` — vanilla's `/recipe` fails with `commands.recipe.failed` there.
pub(crate) fn exec_recipe_command(
    book: &mut PlayerRecipeBook,
    verb: RecipeCommandVerb,
    universe: &[String],
    target: &str,
) -> Option<RecipeCommandOutcome> {
    let universe_set: std::collections::BTreeSet<&str> =
        universe.iter().map(String::as_str).collect();
    let candidates: Vec<String> = if target == "*" {
        universe.to_vec()
    } else {
        if !universe_set.contains(target) {
            return None;
        }
        vec![target.to_string()]
    };
    let mut changed = Vec::new();
    for id in &candidates {
        let flipped = match verb {
            RecipeCommandVerb::Give => book.unlock(id),
            RecipeCommandVerb::Take => book.revoke(id),
        };
        if flipped {
            changed.push(id.clone());
        }
    }
    changed.sort();
    let packets = if changed.is_empty() {
        Vec::new()
    } else {
        let action = match verb {
            RecipeCommandVerb::Give => RecipeBookAction::Add,
            RecipeCommandVerb::Take => RecipeBookAction::Remove,
        };
        vec![encode_update_recipes_book(&UpdateRecipesBook {
            action,
            settings: book.settings,
            recipes: changed.clone(),
            to_highlight: Vec::new(),
        })]
    };
    Some(RecipeCommandOutcome { changed, packets })
}

// ---------------------------------------------------------------------------
// S2C 0x77 UpdateRecipes: RecipeHolder entries
// ---------------------------------------------------------------------------

/// Vanilla `minecraft:recipe_serializer` registry order for 1.21.1 — the ids the
/// 0x77 entry's second field carries (from `RecipeSerializer.<clinit>`).
#[cfg(test)]
const RBS_RECIPE_SERIALIZERS: &[&str] = &[
    "crafting_shaped",                 // 0
    "crafting_shapeless",              // 1
    "crafting_special_armordye",       // 2
    "crafting_special_bookcloning",    // 3
    "crafting_special_mapcloning",     // 4
    "crafting_special_mapextending",   // 5
    "crafting_special_firework_rocket",// 6
    "crafting_special_firework_star",  // 7
    "crafting_special_firework_star_fade", // 8
    "crafting_special_tippedarrow",    // 9
    "crafting_special_bannerduplicate",// 10
    "crafting_special_shielddecoration", // 11
    "crafting_special_shulkerboxcoloring", // 12
    "crafting_special_suspiciousstew", // 13
    "crafting_special_repairitem",     // 14
    "smelting",                        // 15
    "blasting",                        // 16
    "smoking",                         // 17
    "campfire_cooking",                // 18
    "stonecutting",                    // 19
    "smithing_transform",              // 20
    "smithing_trim",                   // 21
    "crafting_decorated_pot",          // 22
];

/// One network ItemStack (`cuq.h`/`cuq.i` in 1.21.1): `count` VarInt, then for a
/// non-empty stack `item_id` VarInt + the component patch. `added` entries carry
/// their component type id plus the already-encoded value bytes — the value
/// codec is per component type, so the wire keeps it opaque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RbsSlot {
    pub(crate) count: i32,
    pub(crate) item_id: i32,
    pub(crate) added: Vec<(i32, Vec<u8>)>,
    pub(crate) removed: Vec<i32>,
}

impl RbsSlot {
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self {
            count: 0,
            item_id: 0,
            added: Vec::new(),
            removed: Vec::new(),
        }
    }

    /// A bare stack with no component patch — the only form an `Ingredient`
    /// entry or a plain recipe result carries.
    pub(crate) fn simple(item_id: i32, count: i32) -> Self {
        Self {
            count,
            item_id,
            added: Vec::new(),
            removed: Vec::new(),
        }
    }
}

/// `cyw` Ingredient on the wire: a VarInt-prefixed list of ItemStacks.
pub(crate) type RbsIngredient = Vec<RbsSlot>;

pub(crate) fn rbs_write_slot(out: &mut Vec<u8>, slot: &RbsSlot) {
    write_varint(out, slot.count as i64);
    if slot.count <= 0 {
        return;
    }
    write_varint(out, slot.item_id as i64);
    write_varint(out, slot.added.len() as i64);
    write_varint(out, slot.removed.len() as i64);
    for (ty, value) in &slot.added {
        write_varint(out, *ty as i64);
        out.extend_from_slice(value);
    }
    for ty in &slot.removed {
        write_varint(out, *ty as i64);
    }
}

/// Decodes the patch counts but accepts only the empty patch: component value
/// lengths are per-type, so an arbitrary patch cannot be walked without the
/// component registry codecs.
#[cfg(test)]
fn rbs_read_slot(b: &mut &[u8]) -> Option<RbsSlot> {
    let count = read_protocol_i32(b)?;
    if count <= 0 {
        return Some(RbsSlot::empty());
    }
    let item_id = read_protocol_i32(b)?;
    let added = read_protocol_i32(b)?;
    let removed = read_protocol_i32(b)?;
    if added != 0 || removed != 0 {
        return None;
    }
    Some(RbsSlot {
        count,
        item_id,
        added: Vec::new(),
        removed: Vec::new(),
    })
}

pub(crate) fn rbs_write_ingredient(out: &mut Vec<u8>, ingredient: &RbsIngredient) {
    write_varint(out, ingredient.len() as i64);
    for slot in ingredient {
        rbs_write_slot(out, slot);
    }
}

/// Vanilla rejects empty ItemStacks anywhere `cuq.i` (not `cuq.h`) is used —
/// an empty slot here fails the decode the same way.
#[cfg(test)]
fn rbs_read_required_slot(b: &mut &[u8]) -> Option<RbsSlot> {
    let slot = rbs_read_slot(b)?;
    if slot.count <= 0 {
        return None;
    }
    Some(slot)
}

#[cfg(test)]
fn rbs_read_ingredient(b: &mut &[u8]) -> Option<RbsIngredient> {
    let n = read_protocol_i32(b)?;
    if !(0..=256).contains(&n) {
        return None;
    }
    let mut v = Vec::with_capacity(n as usize);
    for _ in 0..n {
        v.push(rbs_read_required_slot(b)?);
    }
    Some(v)
}

/// Cooking-family payload (`czm` SimpleCookingSerializer), shared by smelting,
/// blasting, smoking and campfire_cooking.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RbsCookingRecipe {
    group: String,
    /// `cyn` CookingBookCategory ordinal: 0 food, 1 blocks, 2 misc.
    pub(crate) category: i32,
    ingredient: RbsIngredient,
    result: RbsSlot,
    pub(crate) experience: f32,
    pub(crate) cooking_time: i32,
}

/// The `type`-keyed recipe payload of a 0x77 entry. `Special` covers every
/// `czn` SimpleCraftingRecipeSerializer payload (a lone category VarInt),
/// including `crafting_decorated_pot`.
///
/// Test-side decoder of the wire shape the client receives: the live 0x77
/// encoder is `play_protocol::encode_update_recipes_wire` +
/// `update_recipes_entries()` (which reads the loaded recipe registry), and
/// this shape exists so `update_recipes_wire_tests` can decode what that
/// encoder produced back into named fields. It is `#[cfg(test)]` as one unit —
/// the per-variant gates it used to carry made `Stonecutting` look like a
/// production variant when no caller ever constructed it.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RbsRecipe {
    Shaped {
        group: String,
        /// `cyo` CraftingBookCategory ordinal: 0 building, 1 redstone,
        /// 2 equipment, 3 misc.
        category: i32,
        width: i32,
        height: i32,
        /// `width * height` ingredients, row-major — no count prefix.
        ingredients: Vec<RbsIngredient>,
        result: RbsSlot,
        show_notification: bool,
    },
    Shapeless {
        group: String,
        category: i32,
        ingredients: Vec<RbsIngredient>,
        result: RbsSlot,
    },
    Smelting(RbsCookingRecipe),
    Blasting(RbsCookingRecipe),
    Smoking(RbsCookingRecipe),
    CampfireCooking(RbsCookingRecipe),
    Stonecutting {
        group: String,
        ingredient: RbsIngredient,
        result: RbsSlot,
    },
    SmithingTransform {
        template: RbsIngredient,
        base: RbsIngredient,
        addition: RbsIngredient,
        result: RbsSlot,
    },
    SmithingTrim {
        template: RbsIngredient,
        base: RbsIngredient,
        addition: RbsIngredient,
    },
    Special {
        serializer_id: i32,
        category: i32,
    },
}

#[cfg(test)]
impl RbsRecipe {
    /// `czo` Special by serializer name, e.g. `crafting_special_bookcloning`.
    pub(crate) fn special(serializer_name: &str, category: i32) -> Option<Self> {
        let serializer_id = RBS_RECIPE_SERIALIZERS
            .iter()
            .position(|&n| n == serializer_name)? as i32;
        Some(Self::Special {
            serializer_id,
            category,
        })
    }

    pub(crate) fn serializer_id(&self) -> i32 {
        match self {
            Self::Shaped { .. } => 0,
            Self::Shapeless { .. } => 1,
            Self::Smelting(_) => 15,
            Self::Blasting(_) => 16,
            Self::Smoking(_) => 17,
            Self::CampfireCooking(_) => 18,
            Self::Stonecutting { .. } => 19,
            Self::SmithingTransform { .. } => 20,
            Self::SmithingTrim { .. } => 21,
            Self::Special { serializer_id, .. } => *serializer_id,
        }
    }
}

/// `czb` RecipeHolder on the wire: `id` ResourceLocation, then the serializer
/// registry id VarInt, then that serializer's payload.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RbsRecipeEntry {
    id: String,
    pub(crate) recipe: RbsRecipe,
}

#[cfg(test)]
fn rbs_write_cooking(out: &mut Vec<u8>, r: &RbsCookingRecipe) {
    write_str(out, &r.group);
    write_varint(out, r.category as i64);
    rbs_write_ingredient(out, &r.ingredient);
    rbs_write_slot(out, &r.result);
    out.extend_from_slice(&r.experience.to_be_bytes());
    write_varint(out, r.cooking_time as i64);
}

#[cfg(test)]
fn rbs_read_cooking(b: &mut &[u8]) -> Option<RbsCookingRecipe> {
    let group = rbs_read_str(b)?;
    let category = read_protocol_i32(b)?;
    let ingredient = rbs_read_ingredient(b)?;
    let result = rbs_read_required_slot(b)?;
    if b.len() < 4 {
        return None;
    }
    let experience = f32::from_be_bytes(b[..4].try_into().ok()?);
    *b = &b[4..];
    let cooking_time = read_protocol_i32(b)?;
    Some(RbsCookingRecipe {
        group,
        category,
        ingredient,
        result,
        experience,
        cooking_time,
    })
}

/// Test-side encoder of one 0x77 entry, paired with `rbs_read_recipe_entry`
/// and gated with the [`RbsRecipe`] shape it serializes.
#[cfg(test)]
fn rbs_write_recipe_entry(out: &mut Vec<u8>, entry: &RbsRecipeEntry) {
    write_str(out, &entry.id);
    write_varint(out, entry.recipe.serializer_id() as i64);
    match &entry.recipe {
        RbsRecipe::Shaped {
            group,
            category,
            width,
            height,
            ingredients,
            result,
            show_notification,
        } => {
            write_str(out, group);
            write_varint(out, *category as i64);
            write_varint(out, *width as i64);
            write_varint(out, *height as i64);
            for i in ingredients {
                rbs_write_ingredient(out, i);
            }
            rbs_write_slot(out, result);
            out.push(*show_notification as u8);
        }
        RbsRecipe::Shapeless {
            group,
            category,
            ingredients,
            result,
        } => {
            write_str(out, group);
            write_varint(out, *category as i64);
            write_varint(out, ingredients.len() as i64);
            for i in ingredients {
                rbs_write_ingredient(out, i);
            }
            rbs_write_slot(out, result);
        }
        RbsRecipe::Smelting(r)
        | RbsRecipe::Blasting(r)
        | RbsRecipe::Smoking(r)
        | RbsRecipe::CampfireCooking(r) => rbs_write_cooking(out, r),
        RbsRecipe::Stonecutting {
            group,
            ingredient,
            result,
        } => {
            write_str(out, group);
            rbs_write_ingredient(out, ingredient);
            rbs_write_slot(out, result);
        }
        RbsRecipe::SmithingTransform {
            template,
            base,
            addition,
            result,
        } => {
            rbs_write_ingredient(out, template);
            rbs_write_ingredient(out, base);
            rbs_write_ingredient(out, addition);
            rbs_write_slot(out, result);
        }
        RbsRecipe::SmithingTrim {
            template,
            base,
            addition,
        } => {
            rbs_write_ingredient(out, template);
            rbs_write_ingredient(out, base);
            rbs_write_ingredient(out, addition);
        }
        RbsRecipe::Special { category, .. } => write_varint(out, *category as i64),
    }
}

#[cfg(test)]
pub(crate) fn rbs_read_recipe_entry(b: &mut &[u8]) -> Option<RbsRecipeEntry> {
    let id = rbs_read_str(b)?;
    let serializer_id = read_protocol_i32(b)?;
    let recipe = match serializer_id {
        // crafting_shaped
        0 => {
            let group = rbs_read_str(b)?;
            let category = read_protocol_i32(b)?;
            let width = read_protocol_i32(b)?;
            let height = read_protocol_i32(b)?;
            if !(1..=8).contains(&width) || !(1..=8).contains(&height) {
                return None;
            }
            let cells = (width * height) as usize;
            let mut ingredients = Vec::with_capacity(cells);
            for _ in 0..cells {
                ingredients.push(rbs_read_ingredient(b)?);
            }
            let result = rbs_read_required_slot(b)?;
            let show_notification = rbs_read_bool(b)?;
            RbsRecipe::Shaped {
                group,
                category,
                width,
                height,
                ingredients,
                result,
                show_notification,
            }
        }
        // crafting_shapeless
        1 => {
            let group = rbs_read_str(b)?;
            let category = read_protocol_i32(b)?;
            let ingredients = rbs_read_ingredient_list(b)?;
            let result = rbs_read_required_slot(b)?;
            RbsRecipe::Shapeless {
                group,
                category,
                ingredients,
                result,
            }
        }
        // the cooking family shares one serializer payload
        15..=18 => {
            let r = rbs_read_cooking(b)?;
            match serializer_id {
                15 => RbsRecipe::Smelting(r),
                16 => RbsRecipe::Blasting(r),
                17 => RbsRecipe::Smoking(r),
                _ => RbsRecipe::CampfireCooking(r),
            }
        }
        // stonecutting
        19 => {
            let group = rbs_read_str(b)?;
            let ingredient = rbs_read_ingredient(b)?;
            let result = rbs_read_required_slot(b)?;
            RbsRecipe::Stonecutting {
                group,
                ingredient,
                result,
            }
        }
        // smithing_transform
        20 => {
            let template = rbs_read_ingredient(b)?;
            let base = rbs_read_ingredient(b)?;
            let addition = rbs_read_ingredient(b)?;
            let result = rbs_read_required_slot(b)?;
            RbsRecipe::SmithingTransform {
                template,
                base,
                addition,
                result,
            }
        }
        // smithing_trim
        21 => {
            let template = rbs_read_ingredient(b)?;
            let base = rbs_read_ingredient(b)?;
            let addition = rbs_read_ingredient(b)?;
            RbsRecipe::SmithingTrim {
                template,
                base,
                addition,
            }
        }
        // SimpleCraftingRecipeSerializer payloads: a lone category VarInt
        2..=14 | 22 => RbsRecipe::Special {
            serializer_id,
            category: read_protocol_i32(b)?,
        },
        _ => return None,
    };
    Some(RbsRecipeEntry { id, recipe })
}

/// `jv`/shapeless ingredient list: VarInt count + ingredients (distinct from
/// `RbsIngredient`, which is one ingredient's slot list).
#[cfg(test)]
fn rbs_read_ingredient_list(b: &mut &[u8]) -> Option<Vec<RbsIngredient>> {
    let n = read_protocol_i32(b)?;
    if !(0..=256).contains(&n) {
        return None;
    }
    let mut v = Vec::with_capacity(n as usize);
    for _ in 0..n {
        v.push(rbs_read_ingredient(b)?);
    }
    Some(v)
}

/// S2C 0x77 `ClientboundUpdateRecipesPacket` payload, test-side. The live
/// encoder is `play_protocol::encode_update_recipes_wire`, so this stays gated
/// with [`RbsRecipeEntry`].
#[cfg(test)]
fn encode_update_recipes(entries: &[RbsRecipeEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, entries.len() as i64);
    for e in entries {
        rbs_write_recipe_entry(&mut out, e);
    }
    out
}

#[cfg(test)]
fn decode_update_recipes(b: &mut &[u8]) -> Option<Vec<RbsRecipeEntry>> {
    let n = read_protocol_i32(b)?;
    if !(0..=65536).contains(&n) {
        return None;
    }
    let mut v = Vec::with_capacity((n as usize).min(4096));
    for _ in 0..n {
        v.push(rbs_read_recipe_entry(b)?);
    }
    if !b.is_empty() {
        return None;
    }
    Some(v)
}

// ---------------------------------------------------------------------------
// player statistics: engine + S2C 0x04 AwardStats
// ---------------------------------------------------------------------------

/// `minecraft:stat_type` registry order for 1.21.1 (`avz` Stats.<clinit>) — the
/// `categoryId` of each 0x04 entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StatCategory {
    Mined = 0,
    Crafted = 1,
    Used = 2,
    Broken = 3,
    PickedUp = 4,
    Dropped = 5,
    Killed = 6,
    KilledBy = 7,
    Custom = 8,
}

impl StatCategory {
    pub(crate) fn id(self) -> i32 {
        self as i32
    }

    pub(crate) fn from_id(v: i32) -> Option<Self> {
        match v {
            0 => Some(Self::Mined),
            1 => Some(Self::Crafted),
            2 => Some(Self::Used),
            3 => Some(Self::Broken),
            4 => Some(Self::PickedUp),
            5 => Some(Self::Dropped),
            6 => Some(Self::Killed),
            7 => Some(Self::KilledBy),
            8 => Some(Self::Custom),
            _ => None,
        }
    }
}

/// `awa` StatsCounter, keyed by `(stat_type, stat_id)` registry ids. BTreeMap
/// keeps iteration deterministic for both the wire codec and persistence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PlayerStats {
    pub(crate) counts: std::collections::BTreeMap<(StatCategory, i32), i32>,
}

impl PlayerStats {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// `StatsCounter.increment`/`setValue` semantics: the counters saturate at
    /// i32 bounds rather than wrapping.
    pub(crate) fn increment(&mut self, category: StatCategory, stat_id: i32, delta: i32) {
        let e = self.counts.entry((category, stat_id)).or_insert(0);
        *e = e.saturating_add(delta);
    }

    #[cfg(test)]
    pub(crate) fn get(&self, category: StatCategory, stat_id: i32) -> i32 {
        self.counts.get(&(category, stat_id)).copied().unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn reset(&mut self) {
        self.counts.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.counts.len()
    }
}

/// Snapshot codec: a VarInt entry count, then `(category, stat_id,
/// value)` VarInt triples in the map's deterministic order.
#[cfg(test)]
fn encode_stats(stats: &PlayerStats) -> Vec<u8> {
    let mut out = Vec::new();
    write_varint(&mut out, stats.counts.len() as i64);
    for ((cat, stat_id), value) in &stats.counts {
        write_varint(&mut out, cat.id() as i64);
        write_varint(&mut out, *stat_id as i64);
        write_varint(&mut out, *value as i64);
    }
    out
}

#[cfg(test)]
fn decode_stats(b: &mut &[u8]) -> Option<PlayerStats> {
    let n = read_protocol_i32(b)?;
    if !(0..=1_000_000).contains(&n) {
        return None;
    }
    let mut stats = PlayerStats::new();
    for _ in 0..n {
        let cat = StatCategory::from_id(read_protocol_i32(b)?)?;
        let stat_id = read_protocol_i32(b)?;
        let value = read_protocol_i32(b)?;
        stats.counts.insert((cat, stat_id), value);
    }
    if !b.is_empty() {
        return None;
    }
    Some(stats)
}

/// S2C 0x04 `ClientboundAwardStatsPacket` payload.
#[cfg(test)]
pub(crate) fn encode_award_stats(stats: &PlayerStats) -> Vec<u8> {
    encode_stats(stats)
}

#[cfg(test)]
pub(crate) fn decode_award_stats(b: &mut &[u8]) -> Option<PlayerStats> {
    decode_stats(b)
}

/// Answers C2S 0x09 `ServerboundClientCommandPacket` action 1
/// (`REQUEST_STATS`): the 0x04 AwardStats payload for the player.
#[cfg(test)]
fn handle_client_stats_request(stats: &PlayerStats) -> Vec<u8> {
    encode_award_stats(stats)
}

// ---------------------------------------------------------------------------
// S2C 0x6d ClientboundTabListPacket: header + footer text components
// ---------------------------------------------------------------------------

/// Header and footer as anonymous NBT text components (`{"text":"..."}` via
/// `chat_nbt`, matching `xb.d` ComponentSerialization on the wire).
pub(crate) fn encode_tab_list(header_text: &str, footer_text: &str) -> Vec<u8> {
    let mut out = chat_nbt(header_text);
    out.extend_from_slice(&chat_nbt(footer_text));
    out
}

// ---------------------------------------------------------------------------
// custom statistics (`minecraft:custom_stat`): name → registry id
// ---------------------------------------------------------------------------

/// The registry every `Stats.CUSTOM` statistic lives in.
const RBS_CUSTOM_STAT_REGISTRY: &str = "minecraft:custom_stat";

/// The pinned 767 table, built once. `registry_id` is the only id source the
/// custom-statistic path reads, so no call site can carry its own number.
pub(crate) fn rbs_protocol_table() -> &'static megu_proto::ProtocolTable {
    static TABLE: OnceLock<megu_proto::ProtocolTable> = OnceLock::new();
    TABLE.get_or_init(megu_proto::ProtocolTable::v767_builtin)
}

/// Id of a custom statistic in `table`'s `minecraft:custom_stat` registry.
///
/// Accepts both spellings a caller may hold — `minecraft:play_time` and the
/// bare `play_time` — by normalizing to a resource location first, so the
/// registry lookup is the single place the name is interpreted.
fn custom_stat_id_in(table: &megu_proto::ProtocolTable, name: &str) -> Option<i32> {
    let canonical = dp_norm_id(name);
    let id = table.registry_id(RBS_CUSTOM_STAT_REGISTRY, &canonical)?;
    i32::try_from(id).ok()
}

/// Id of a vanilla custom statistic (`minecraft:play_time`, `play_time`) in the
/// pinned 767 table, or `None` when the name is not a registered custom stat.
pub(crate) fn custom_stat_id(name: &str) -> Option<i32> {
    custom_stat_id_in(rbs_protocol_table(), name)
}

/// Custom-statistic resolutions that found no id, so a table-side gap is
/// observable instead of silently zero: vanilla's `BuiltInRegistries.CUSTOM_STAT`
/// is registered in code (`Stats.register`), so its ids reach this port only
/// through the pinned table. Debt (AGENTS.md §Data-driven vanilla parity): the
/// table does not carry that registry yet, and the extractor that would emit it
/// (`tools/vanilla_data`, alongside the `minecraft:menu`/component registries)
/// has no `custom_stat` pass. Until it lands `stat_increment_custom` records the
/// miss and awards nothing — it never invents an id.
static CUSTOM_STAT_MISSES: AtomicU64 = AtomicU64::new(0);

fn note_custom_stat_miss(name: &str) {
    let count = CUSTOM_STAT_MISSES.fetch_add(1, Ordering::Relaxed) + 1;
    if count == 1 || crate::trace_env::env_flag!("STATS_TRACE") {
        eprintln!(
            "megu-server: stats: custom statistic `{name}` has no id in the pinned 767 \
             `{RBS_CUSTOM_STAT_REGISTRY}` registry — the award is dropped; extend the \
             vanilla-data extractor to publish it"
        );
    }
}

/// `Stats.CUSTOM.get(name)` for a live client: the resolved registry id, or an
/// observed miss.
pub(crate) fn stat_increment_custom(c: &Client, name: &str, delta: i32) {
    match custom_stat_id(name) {
        Some(id) => stat_increment(c, StatCategory::Custom, id, delta),
        None => note_custom_stat_miss(name),
    }
}

/// `interact_with_<block>` / `open_<block>`: vanilla's block-interaction
/// statistics are the statistic name formed from the block's path, with the two
/// legacy spellings that predate the namespace (`interact_with_stonecutter`,
/// `interact_with_brewingstand`, `open_enderchest`) resolved by the same rule
/// once the underscores are dropped. Nothing here enumerates blocks: the name is
/// derived from the registry name the world already resolved, and
/// [`custom_stat_id`] decides whether that statistic exists.
fn custom_stat_id_for_block_in(
    table: &megu_proto::ProtocolTable,
    prefix: &str,
    block_name: &str,
) -> Option<i32> {
    let bare = dp_bare_id(block_name);
    if let Some(id) = custom_stat_id_in(table, &format!("{prefix}_{bare}")) {
        return Some(id);
    }
    let joined = bare.replace('_', "");
    if joined == bare {
        return None;
    }
    custom_stat_id_in(table, &format!("{prefix}_{joined}"))
}

fn custom_stat_id_for_block(prefix: &str, block_name: &str) -> Option<i32> {
    custom_stat_id_for_block_in(rbs_protocol_table(), prefix, block_name)
}

/// `Stats.INTERACT_WITH_*` for a workstation the player just opened.
pub(crate) fn stat_increment_block_interact(c: &Client, block_name: &str) {
    if let Some(id) = custom_stat_id_for_block("interact_with", block_name) {
        stat_increment(c, StatCategory::Custom, id, 1);
    }
}

/// `ServerPlayerGameMode.useItem`: `Stats.ITEM_USED` for the item whose own
/// `use` ran to completion, keyed by the item registry id.
pub(crate) fn stat_increment_used(c: &Client, item: i64) {
    if let Ok(stat_id) = i32::try_from(item) {
        stat_increment(c, StatCategory::Used, stat_id, 1);
    }
}

/// `Stats.OPEN_CHEST`/`OPEN_BARREL`/`OPEN_SHULKER_BOX`/`OPEN_ENDERCHEST` for a
/// storage window the player just opened.
pub(crate) fn stat_increment_container_open(c: &Client, block_name: &str) {
    if let Some(id) = custom_stat_id_for_block("open", block_name) {
        stat_increment(c, StatCategory::Custom, id, 1);
    }
}

// ---------------------------------------------------------------------------
// recipe unlocks: obtaining an item grants every recipe that uses it
// ---------------------------------------------------------------------------
//
// Vanilla's owner is `ServerRecipeBook` + the `minecraft:recipes/**` advancement
// files: a recipe unlocks when the player first holds one of its ingredients,
// and the grant goes out as `ClientboundRecipePacket` ADD. The ingredient sets
// here come from the same `data/<ns>/(recipe|recipes)/**.json` walk the `0x77`
// recipe packet is built from (`update_recipe_files`), so the book can only
// offer recipes the client was told about.

/// The keys a recipe JSON spells its ingredients under, across every family the
/// 1.21.1 serializers carry: shaped `key`, shapeless/cooking `ingredients`,
/// stonecutting/smithing singular slots.
const RBS_INGREDIENT_KEYS: &[&str] = &[
    "ingredients",
    "ingredient",
    "key",
    "template",
    "base",
    "addition",
];

/// Index key prefix for a tag ingredient (`tag:minecraft:oak_logs`); an
/// explicit item is keyed as `item:oak_log`.
const RBS_INDEX_TAG: &str = "tag:";
const RBS_INDEX_ITEM: &str = "item:";

fn rbs_index_key_item(name: &str) -> String {
    format!("{RBS_INDEX_ITEM}{}", dp_bare_id(&dp_norm_id(name)))
}

fn rbs_index_key_tag(name: &str) -> String {
    format!("{RBS_INDEX_TAG}{}", dp_norm_id(name.trim_start_matches('#')))
}

/// Every ingredient key an ingredient spec names. Tags stay unexpanded here: a
/// tag's membership is the loaded `item` tag registry's answer, read at query
/// time by [`item_in_tag_or_vanilla`] — expanding it at build time would freeze
/// whatever the packs happened to declare.
fn rbs_ingredient_keys(spec: &J, out: &mut std::collections::BTreeSet<String>) {
    match spec {
        J::Str(s) => {
            let s = s.trim();
            if s.is_empty() {
                return;
            }
            out.insert(match s.strip_prefix('#') {
                Some(tag) => rbs_index_key_tag(tag),
                None => rbs_index_key_item(s),
            });
        }
        J::Arr(items) => {
            for item in items {
                rbs_ingredient_keys(item, out);
            }
        }
        J::Obj(_) => {
            if let Some(item) = spec.get("item").map(J::str).filter(|s| !s.is_empty()) {
                out.insert(rbs_index_key_item(item));
            }
            if let Some(tag) = spec.get("tag").map(J::str).filter(|s| !s.is_empty()) {
                out.insert(rbs_index_key_tag(tag));
            }
        }
        J::Null | J::Num(_) => {}
    }
}

/// Bound on the unlock index: at most this many distinct ingredient keys and
/// recipe ids are remembered. Vanilla's own set is a few thousand ids, so the
/// caps only bind a pathological pack tree — and the cap is announced rather
/// than silently truncating the book.
const RBS_RECIPE_INDEX_MAX_RECIPES: usize = 1 << 16;
const RBS_RECIPE_INDEX_MAX_KEYS: usize = 1 << 18;

fn note_recipe_index_capped() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        eprintln!(
            "megu-server: recipes: the unlock index hit its cap ({} recipes, {} ingredient \
             keys) — later recipes are not auto-unlocked",
            RBS_RECIPE_INDEX_MAX_RECIPES, RBS_RECIPE_INDEX_MAX_KEYS
        );
    });
}

/// `ingredient key -> recipe ids`, rebuilt once per datapack revision
/// (`CONTENT_REVISION`) because it walks every recipe file.
fn rbs_recipe_unlock_index_build() -> HashMap<String, Vec<String>> {
    let mut index: HashMap<String, Vec<String>> = HashMap::new();
    let mut recipes = 0usize;
    for (path, body) in update_recipe_files() {
        if recipes >= RBS_RECIPE_INDEX_MAX_RECIPES {
            note_recipe_index_capped();
            break;
        }
        let Some(id) = rbs_recipe_id(&path) else {
            continue;
        };
        let Some(json) = jparse(body.as_bytes()) else {
            continue;
        };
        recipes += 1;
        let mut keys = std::collections::BTreeSet::new();
        for key in RBS_INGREDIENT_KEYS {
            if let Some(spec) = json.get(key) {
                rbs_ingredient_keys(spec, &mut keys);
            }
        }
        for key in keys {
            if index.len() >= RBS_RECIPE_INDEX_MAX_KEYS && !index.contains_key(&key) {
                note_recipe_index_capped();
                continue;
            }
            index.entry(key).or_default().push(id.clone());
        }
    }
    for ids in index.values_mut() {
        ids.sort();
        ids.dedup();
    }
    index
}

pub(crate) type RecipeUnlockIndexCache = (u64, HashMap<String, Vec<String>>);

pub(crate) fn rbs_recipe_unlock_index() -> &'static Mutex<RecipeUnlockIndexCache> {
    &server_stores_root().rbs_recipe_unlock_index
}

/// The recipe ids whose ingredients name `item_name`, sorted: the explicit item
/// key plus every `#tag` ingredient the item is a member of.
fn recipes_unlocked_by_item(item_name: &str) -> Vec<String> {
    let bare = dp_bare_id(&dp_norm_id(item_name)).to_owned();
    let revision = content_revision();
    let mut index = rbs_recipe_unlock_index()
        .lock_unpoison();
    if index.0 != revision {
        index.1 = rbs_recipe_unlock_index_build();
        index.0 = revision;
    }
    let mut ids = index
        .1
        .get(&rbs_index_key_item(&bare))
        .cloned()
        .unwrap_or_default();
    let Some(item_id) = name_to_item(&bare) else {
        return ids;
    };
    for (key, tagged) in &index.1 {
        let Some(tag) = key.strip_prefix(RBS_INDEX_TAG) else {
            continue;
        };
        if item_in_tag_or_vanilla(item_id, &bare, tag) {
            ids.extend(tagged.iter().cloned());
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// `ServerRecipeBook.addRecipes` + one `0x41` ADD packet: unlock every id the
/// server actually knows and report the ones that flipped. Recipes already in
/// the book — and ids no loaded datapack declares — are skipped in silence,
/// matching vanilla's `byKey` miss.
pub(crate) fn unlock_named_recipes_and_sync(c: &Client, ids: &[String]) -> Vec<String> {
    let universe: std::collections::BTreeSet<String> = recipe_ids()
        .lock_unpoison()
        .iter()
        .cloned()
        .collect();
    let mut changed: Vec<String> = Vec::new();
    let packet = {
        let mut books = recipe_books().lock_unpoison();
        let book = books.entry(c.uuid).or_default();
        for id in ids {
            if universe.contains(id) && book.unlock(id) {
                changed.push(id.clone());
            }
        }
        if changed.is_empty() {
            None
        } else {
            changed.sort();
            Some(encode_update_recipes_book(&UpdateRecipesBook {
                action: RecipeBookAction::Add,
                settings: book.settings,
                recipes: changed.clone(),
                to_highlight: Vec::new(),
            }))
        }
    };
    if let Some(payload) = packet {
        let _ = send_packet(
            &mut c.sock.lock_unpoison(),
            0x41,
            payload,
        );
    }
    changed
}

/// Unlock every recipe `item_name` is an ingredient of and push the `0x41` ADD
/// the client's Recipe Book needs to populate organically. Returns the ids that
/// flipped.
pub(crate) fn unlock_recipes_for_item_and_sync(c: &Client, item_name: &str) -> Vec<String> {
    let ids = recipes_unlocked_by_item(item_name);
    if ids.is_empty() {
        return Vec::new();
    }
    unlock_named_recipes_and_sync(c, &ids)
}

/// One result-slot take: `Stats.ITEM_CRAFTED` for the taken count plus the
/// recipe unlocks the new stack earns. The advancement triggers are the
/// caller's, through [`crafted_take_triggers`], so a shift-click's repeated
/// takes walk the advancement set once instead of once per stack.
///
/// Callers must hold no inventory or cursor guard: the unlock path re-reads the
/// recipe book and the socket.
pub(crate) fn crafted_take_stats_and_unlock(c: &Client, item: i64, count: u8) {
    if item <= 0 || count == 0 {
        return;
    }
    let Ok(stat_id) = i32::try_from(item) else {
        return;
    };
    stat_increment(c, StatCategory::Crafted, stat_id, i32::from(count));
    if let Some(name) = item_to_name(item) {
        let _ = unlock_recipes_for_item_and_sync(c, name);
    }
}

/// `ResultSlot.checkTakeAchievements`'s trigger half: a take changed the
/// player's inventory and completed a recipe.
///
/// Callers must hold no inventory guard — the `inventory_changed` predicate
/// reads the inventory.
pub(crate) fn crafted_take_triggers(c: &Client) {
    adv_event(&c.name, "inventory_changed", None);
    adv_event(&c.name, "recipe_crafted", None);
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod recipes_and_stats_tests {
    use super::*;

    fn decode_client_command_action(b: &mut &[u8]) -> Option<i32> {
        let action = read_protocol_i32(b)?;
        if !b.is_empty() {
            return None;
        }
        Some(action)
    }

    fn decode_tab_list(b: &mut &[u8]) -> Option<(nbt::Tag, nbt::Tag)> {
        let header = nbt::read_network_nbt(b).ok()?;
        let footer = nbt::read_network_nbt(b).ok()?;
        if !b.is_empty() {
            return None;
        }
        Some((header, footer))
    }

    fn book_settings(open: [bool; 4], filter: [bool; 4]) -> RecipeBookSettings {
        let mut s = RecipeBookSettings::default();
        for (i, cat) in RecipeBookCategory::ALL.iter().enumerate() {
            s.set(*cat, open[i], filter[i]);
        }
        s
    }

    #[test]
    fn recipe_book_0x41_init_add_remove_and_c2s_0x28_0x29_0x22_roundtrip() {
        // 0x41 INIT: action 0, eight booleans in RecipeBookType order, the
        // unlocked list, then the to_highlight list.
        let settings = book_settings([true, false, true, false], [false, true, false, true]);
        let init = UpdateRecipesBook {
            action: RecipeBookAction::Init,
            settings,
            recipes: vec!["minecraft:torch".into(), "minecraft:furnace".into()],
            to_highlight: vec!["minecraft:furnace".into()],
        };
        let wire = encode_update_recipes_book(&init);
        assert_eq!(wire[0], 0x00); // action INIT
        assert_eq!(
            &wire[1..9],
            &[1, 0, 0, 1, 1, 0, 0, 1],
            "open/filter pairs in crafting, furnace, blast, smoker order"
        );
        let mut rest = &wire[..];
        let decoded = decode_update_recipes_book(&mut rest).unwrap();
        assert_eq!(decoded, init);
        assert!(rest.is_empty());

        // ADD and REMOVE carry no to_highlight field.
        for action in [RecipeBookAction::Add, RecipeBookAction::Remove] {
            let p = UpdateRecipesBook {
                action,
                settings: RecipeBookSettings::default(),
                recipes: vec!["minecraft:stick".into()],
                to_highlight: vec!["minecraft:must_not_encode".into()],
            };
            let wire = encode_update_recipes_book(&p);
            let mut rest = &wire[..];
            let back = decode_update_recipes_book(&mut rest).unwrap();
            assert!(rest.is_empty());
            assert_eq!(back.action, action);
            assert_eq!(back.recipes, p.recipes);
            assert!(back.to_highlight.is_empty());
        }

        // C2S 0x28: bookId varint + two booleans, applied to the book page.
        let mut book = PlayerRecipeBook::new();
        let wire = encode_recipe_book_change_settings(&RecipeBookChangeSettings {
            book_type: RecipeBookCategory::BlastFurnace,
            book_open: true,
            filter_active: true,
        });
        assert_eq!(wire, &[0x02, 0x01, 0x01]);
        let mut rest = &wire[..];
        let s = decode_recipe_book_change_settings(&mut rest).unwrap();
        assert!(rest.is_empty());
        book.apply_book_settings(s.book_type, s.book_open, s.filter_active);
        let page = book.settings.page(RecipeBookCategory::BlastFurnace);
        assert!(page.gui_open && page.filtering_craftable);
        assert!(!book.settings.page(RecipeBookCategory::Crafting).gui_open);

        // C2S 0x29: the seen recipe leaves the displayed/highlight set only.
        book.unlock("minecraft:torch");
        assert!(book.displayed.contains("minecraft:torch"));
        let wire = encode_recipe_book_seen_recipe("minecraft:torch");
        let mut rest = &wire[..];
        let id = decode_recipe_book_seen_recipe(&mut rest).unwrap();
        assert!(rest.is_empty());
        assert_eq!(id, "minecraft:torch");
        book.seen_recipe(&id);
        assert!(!book.displayed.contains("minecraft:torch"));
        assert!(book.is_unlocked("minecraft:torch"));

        // C2S 0x22: containerId i8 + recipeId string + makeAll bool.
        let mut wire = Vec::new();
        wire.push(0x02u8); // window 2
        write_str(&mut wire, "minecraft:torch");
        wire.push(0x01);
        let mut rest = &wire[..];
        let place = decode_place_recipe(&mut rest).unwrap();
        assert!(rest.is_empty());
        assert_eq!(place.window_id, 2);
        assert_eq!(place.recipe_id, "minecraft:torch");
        assert!(place.make_all);
    }

    #[test]
    fn update_recipes_0x77_encodes_shaped_shapeless_smelting_stonecutting_and_smithing()
     {
        let stick = RbsSlot::simple(280, 4); // minecraft:stick = item id 280
        let plank = vec![RbsSlot::simple(5, 1)];
        let entries = vec![
            // crafting_shaped: group, category, w, h, w*h ingredients, result, notify
            RbsRecipeEntry {
                id: "minecraft:stick".into(),
                recipe: RbsRecipe::Shaped {
                    group: String::new(),
                    category: 3, // misc
                    width: 1,
                    height: 2,
                    ingredients: vec![plank.clone(), plank.clone()],
                    result: stick.clone(),
                    show_notification: false,
                },
            },
            RbsRecipeEntry {
                id: "minecraft:fire_charge".into(),
                recipe: RbsRecipe::Shapeless {
                    group: "fire".into(),
                    category: 3,
                    ingredients: vec![vec![RbsSlot::simple(377, 1)], vec![RbsSlot::simple(289, 1)]],
                    result: RbsSlot::simple(385, 3),
                },
            },
            RbsRecipeEntry {
                id: "minecraft:cooked_beef".into(),
                recipe: RbsRecipe::Smelting(RbsCookingRecipe {
                    group: String::new(),
                    category: 0, // food
                    ingredient: vec![RbsSlot::simple(363, 1)],
                    result: RbsSlot::simple(364, 1),
                    experience: 0.35,
                    cooking_time: 200,
                }),
            },
            RbsRecipeEntry {
                id: "minecraft:cut_sandstone".into(),
                recipe: RbsRecipe::Stonecutting {
                    group: String::new(),
                    ingredient: vec![RbsSlot::simple(24, 1)],
                    result: RbsSlot::simple(151, 1),
                },
            },
            RbsRecipeEntry {
                id: "minecraft:netherite_chestplate".into(),
                recipe: RbsRecipe::SmithingTransform {
                    template: vec![RbsSlot::simple(2266, 1)],
                    base: vec![RbsSlot::simple(311, 1)],
                    addition: vec![RbsSlot::simple(1065, 1)],
                    result: RbsSlot::simple(745, 1),
                },
            },
            RbsRecipeEntry {
                id: "minecraft:bolt_armor_trim".into(),
                recipe: RbsRecipe::SmithingTrim {
                    template: vec![RbsSlot::simple(2256, 1)],
                    base: vec![RbsSlot::simple(311, 1)],
                    addition: vec![RbsSlot::simple(1049, 1)],
                },
            },
            RbsRecipeEntry {
                id: "minecraft:armor_dye".into(),
                recipe: RbsRecipe::special("crafting_special_armordye", 3).unwrap(),
            },
        ];

        // Exact byte check on the shaped entry head: id, serializer 0, group
        // "", category 3, 1x2 grid, two identical plank ingredients, result.
        let mut one = Vec::new();
        rbs_write_recipe_entry(&mut one, &entries[0]);
        let mut expect = Vec::new();
        write_str(&mut expect, "minecraft:stick");
        write_varint(&mut expect, 0); // serializer crafting_shaped
        write_varint(&mut expect, 0); // group ""
        write_varint(&mut expect, 3); // category misc
        write_varint(&mut expect, 1); // width
        write_varint(&mut expect, 2); // height
        for _ in 0..2 {
            write_varint(&mut expect, 1); // ingredient: 1 stack
            write_varint(&mut expect, 1); // count
            write_varint(&mut expect, 5); // oak_planks item id
            write_varint(&mut expect, 0); // added components
            write_varint(&mut expect, 0); // removed components
        }
        write_varint(&mut expect, 4); // result count
        write_varint(&mut expect, 280); // stick
        write_varint(&mut expect, 0);
        write_varint(&mut expect, 0);
        expect.push(0); // show_notification false
        assert_eq!(one, expect);

        let wire = encode_update_recipes(&entries);
        assert_eq!(wire[0], 7); // count
        let mut rest = &wire[..];
        let back = decode_update_recipes(&mut rest).unwrap();
        assert!(rest.is_empty());
        assert_eq!(back, entries);
    }

    #[test]
    fn recipe_command_give_take_wildcard_and_single_updates_book() {
        let universe: Vec<String> = [
            "minecraft:torch",
            "minecraft:furnace",
            "minecraft:stick",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let mut book = PlayerRecipeBook::new();

        // give <single>: unlocks, marks displayed, emits an ADD packet.
        let out =
            exec_recipe_command(&mut book, RecipeCommandVerb::Give, &universe, "minecraft:torch")
                .unwrap();
        assert_eq!(out.changed, vec!["minecraft:torch".to_string()]);
        assert_eq!(out.packets.len(), 1);
        let mut rest = &out.packets[0][..];
        let pkt = decode_update_recipes_book(&mut rest).unwrap();
        assert_eq!(pkt.action, RecipeBookAction::Add);
        assert_eq!(pkt.recipes, out.changed);
        assert!(book.is_unlocked("minecraft:torch"));
        assert!(book.displayed.contains("minecraft:torch"));

        // Re-giving the same recipe is a no-op: no delta, no packet.
        let out =
            exec_recipe_command(&mut book, RecipeCommandVerb::Give, &universe, "minecraft:torch")
                .unwrap();
        assert!(out.changed.is_empty() && out.packets.is_empty());

        // take <single>: revokes, emits a REMOVE packet.
        let out =
            exec_recipe_command(&mut book, RecipeCommandVerb::Take, &universe, "minecraft:torch")
                .unwrap();
        assert_eq!(out.changed, vec!["minecraft:torch".to_string()]);
        let mut rest = &out.packets[0][..];
        assert_eq!(
            decode_update_recipes_book(&mut rest).unwrap().action,
            RecipeBookAction::Remove
        );
        assert!(!book.is_unlocked("minecraft:torch"));

        // Unknown single recipe -> command fails (None).
        assert!(
            exec_recipe_command(&mut book, RecipeCommandVerb::Give, &universe, "minecraft:nope")
                .is_none()
        );

        // give * unlocks every recipe in the universe in one ADD packet.
        let mut sorted_universe = universe.clone();
        sorted_universe.sort();
        let out =
            exec_recipe_command(&mut book, RecipeCommandVerb::Give, &universe, "*").unwrap();
        assert_eq!(out.changed, sorted_universe);
        assert_eq!(book.unlocked.len(), 3);
        assert_eq!(book.to_highlight(), sorted_universe);

        // take * clears the whole book.
        let out =
            exec_recipe_command(&mut book, RecipeCommandVerb::Take, &universe, "*").unwrap();
        assert_eq!(out.changed, sorted_universe);
        assert!(book.unlocked.is_empty() && book.displayed.is_empty());
    }

    #[test]
    fn player_stats_increment_persistence_and_0x04_award_stats_roundtrip() {
        let mut stats = PlayerStats::new();
        stats.increment(StatCategory::Mined, 15, 3); // mined:stone x3
        stats.increment(StatCategory::Mined, 15, 2);
        stats.increment(StatCategory::Killed, 50, 1);
        stats.increment(StatCategory::Custom, 7, i32::MAX);
        assert_eq!(stats.get(StatCategory::Mined, 15), 5);
        assert_eq!(stats.get(StatCategory::Used, 15), 0);

        // saturating counter: never wraps past i32::MAX.
        stats.increment(StatCategory::Custom, 7, 1);
        assert_eq!(stats.get(StatCategory::Custom, 7), i32::MAX);

        // deterministic snapshot codec: stable bytes, strict roundtrip.
        let snap = encode_stats(&stats);
        assert_eq!(snap, encode_stats(&stats));
        let mut rest = &snap[..];
        let back = decode_stats(&mut rest).unwrap();
        assert!(rest.is_empty());
        assert_eq!(back, stats);
        // trailing garbage is rejected.
        let mut junk = snap.clone();
        junk.push(0xff);
        assert!(decode_stats(&mut &junk[..]).is_none());

        // reset clears everything.
        let mut cleared = back.clone();
        cleared.reset();
        assert_eq!(cleared.len(), 0);

        // 0x04 AwardStats: count + (category, stat, value) VarInt triples.
        let wire = encode_award_stats(&stats);
        assert_eq!(wire[0], 3); // three counters
        let mut expect = Vec::new();
        write_varint(&mut expect, 3);
        for (cat, stat, value) in [
            (StatCategory::Mined.id(), 15, 5),
            (StatCategory::Killed.id(), 50, 1),
            (StatCategory::Custom.id(), 7, i32::MAX),
        ] {
            write_varint(&mut expect, cat as i64);
            write_varint(&mut expect, stat as i64);
            write_varint(&mut expect, value as i64);
        }
        assert_eq!(wire, expect);
        let mut rest = &wire[..];
        assert_eq!(decode_award_stats(&mut rest).unwrap(), stats);
        assert!(rest.is_empty());

        // C2S 0x09 client_command action 1 (request stats) -> the 0x04 payload.
        let mut req = Vec::new();
        write_varint(&mut req, 1);
        let mut rest = &req[..];
        assert_eq!(decode_client_command_action(&mut rest).unwrap(), 1);
        assert_eq!(handle_client_stats_request(&stats), wire);
    }

    #[test]
    fn tab_list_0x6d_header_footer_roundtrip() {
        let wire = encode_tab_list("Welcome", "megu");
        assert_eq!(wire[0], 0x0a); // anonymous TAG_Compound
        let mut rest = &wire[..];
        let (header, footer) = decode_tab_list(&mut rest).unwrap();
        assert!(rest.is_empty());
        let text = |t: &nbt::Tag| {
            t.get("text")
                .and_then(|t| t.string())
                .and_then(|s| s.to_utf8().ok())
        };
        assert_eq!(text(&header).as_deref(), Some("Welcome"));
        assert_eq!(text(&footer).as_deref(), Some("megu"));

        // The encoded form is byte-identical to two chat_nbt components.
        let mut expect = chat_nbt("Welcome");
        expect.extend_from_slice(&chat_nbt("megu"));
        assert_eq!(wire, expect);

        // Trailing bytes and a truncated footer are rejected.
        let mut bad = wire.clone();
        bad.push(0);
        assert!(decode_tab_list(&mut &bad[..]).is_none());
        assert!(decode_tab_list(&mut &wire[..wire.len() - 1]).is_none());
    }

    /// The custom-statistic path has one id source: the pinned protocol table's
    /// `minecraft:custom_stat` registry. A caller may hold either spelling, and
    /// the block-derived names (`interact_with_*`, `open_*`) resolve through the
    /// same lookup, so no call site carries a number.
    #[test]
    fn custom_stat_ids_resolve_through_the_protocol_table() {
        let mut table = megu_proto::ProtocolTable::v767_builtin();
        // The rows a `BuiltInRegistries.CUSTOM_STAT` extractor publishes, in
        // `Stats.register` order.
        table.insert_registry(
            RBS_CUSTOM_STAT_REGISTRY,
            megu_proto::Registry::from_dense_names(&[
                "minecraft:leave_game",
                "minecraft:play_time",
                "minecraft:play_one_minute",
                "minecraft:time_since_death",
                "minecraft:time_since_rest",
                "minecraft:sneak_time",
                "minecraft:walk_one_cm",
                "minecraft:interact_with_crafting_table",
                "minecraft:interact_with_stonecutter",
            ]),
        );
        assert_eq!(custom_stat_id_in(&table, "minecraft:play_time"), Some(1));
        assert_eq!(custom_stat_id_in(&table, "play_time"), Some(1));
        assert_eq!(
            custom_stat_id_in(&table, "minecraft:interact_with_crafting_table"),
            Some(7)
        );
        // Block-derived names: the plain `interact_with_<path>` spelling first,
        // then vanilla's pre-namespace `interact_with_stonecutter`.
        assert_eq!(
            custom_stat_id_for_block_in(&table, "interact_with", "minecraft:crafting_table"),
            Some(7)
        );
        assert_eq!(
            custom_stat_id_for_block_in(&table, "interact_with", "stonecutter"),
            Some(8)
        );
        // A block with no statistic, and a name the registry does not hold, are
        // misses — never a guess.
        assert_eq!(custom_stat_id_for_block_in(&table, "open", "barrel"), None);
        assert_eq!(custom_stat_id_in(&table, "minecraft:not_a_stat"), None);

        // Production resolves against the pinned table itself, not a copy, and a
        // miss there is counted so a table-side gap stays observable.
        assert_eq!(
            custom_stat_id("minecraft:play_time"),
            custom_stat_id_in(rbs_protocol_table(), "minecraft:play_time")
        );
        let misses = CUSTOM_STAT_MISSES.load(Ordering::Relaxed);
        note_custom_stat_miss("minecraft:not_a_stat");
        assert!(CUSTOM_STAT_MISSES.load(Ordering::Relaxed) > misses);
    }

    /// Obtaining an ingredient unlocks every loaded recipe that uses it, and the
    /// grant lands on the UUID-keyed `PlayerRecipeBook` with one `0x41` ADD the
    /// client's Recipe Book can render.
    ///
    /// The unlock itself is read out of the loaded recipe table, so the fixture
    /// needs the base pack's `data/minecraft/recipe/*` files
    /// (`#[cfg(megu_vanilla_data)]`).
    #[test]
    #[cfg(megu_vanilla_data)]
    fn obtaining_an_ingredient_unlocks_its_recipes_into_the_uuid_keyed_book() {
        let _world = crate::world_guard();
        // `data/minecraft/recipe/oak_planks.json` is a shapeless recipe whose
        // only ingredient is `#minecraft:oak_logs`, so holding an oak log is
        // what unlocks the planks — the loaded recipe set answers, not a list.
        let plank_recipes = recipes_unlocked_by_item("minecraft:oak_log");
        assert!(
            plank_recipes.iter().any(|id| id == "minecraft:oak_planks"),
            "{plank_recipes:?}"
        );
        // Ingredient-driven, not result-driven: planks do not unlock the planks
        // recipe, and an item nothing names unlocks nothing.
        assert!(!recipes_unlocked_by_item("minecraft:oak_planks")
            .iter()
            .any(|id| id == "minecraft:oak_planks"));
        assert!(recipes_unlocked_by_item("minecraft:not_an_item_at_all").is_empty());

        let (mut client, mut rx) = crate::effect_tests::client_pair_with_eid(931_401);
        client.uuid = [0x41; 16];
        let client = Arc::new(client);
        let saved_books =
            std::mem::take(&mut *recipe_books().lock_unpoison());
        let saved_ids = std::mem::take(&mut *recipe_ids().lock_unpoison());
        recipe_ids()
            .lock_unpoison()
            .insert("minecraft:oak_planks".to_owned());

        let unlocked = unlock_recipes_for_item_and_sync(&client, "minecraft:oak_log");
        assert_eq!(unlocked, vec!["minecraft:oak_planks".to_owned()]);
        // The book is keyed by the player's UUID, so the INIT a later join sends
        // carries the unlock.
        assert!(player_recipe_book(client.uuid).is_unlocked("minecraft:oak_planks"));
        let deadline = Instant::now() + std::time::Duration::from_millis(250);
        let (id, body) = read_packet(&mut rx, deadline).expect("0x41 ADD packet");
        assert_eq!(id, 0x41);
        let mut rest = &body[..];
        let packet = decode_update_recipes_book(&mut rest).expect("recipe book payload");
        assert_eq!(packet.action, RecipeBookAction::Add);
        assert_eq!(packet.recipes, unlocked);

        // Re-obtaining the same item is a no-op: the book already holds it and
        // no second packet goes out.
        assert!(unlock_recipes_for_item_and_sync(&client, "minecraft:oak_log").is_empty());
        assert!(read_packet(&mut rx, deadline).is_none());

        *recipe_books().lock_unpoison() = saved_books;
        *recipe_ids().lock_unpoison() = saved_ids;
    }

    /// A knowledge book's `minecraft:recipes` list grants through the same
    /// UUID-keyed book, so the recipes survive the session and the join INIT
    /// carries them.
    #[test]
    fn knowledge_book_recipes_unlock_named_ids_into_the_uuid_keyed_book() {
        let _world = crate::world_guard();
        let (mut client, mut rx) = crate::effect_tests::client_pair_with_eid(931_402);
        client.uuid = [0x42; 16];
        let client = Arc::new(client);
        let saved_books =
            std::mem::take(&mut *recipe_books().lock_unpoison());
        let saved_ids = std::mem::take(&mut *recipe_ids().lock_unpoison());
        for id in ["fixture:one", "fixture:two"] {
            recipe_ids()
                .lock_unpoison()
                .insert(id.to_owned());
        }
        let named = vec![
            "fixture:one".to_owned(),
            "fixture:absent".to_owned(),
            "fixture:two".to_owned(),
        ];
        let unlocked = unlock_named_recipes_and_sync(&client, &named);
        assert_eq!(
            unlocked,
            vec!["fixture:one".to_owned(), "fixture:two".to_owned()]
        );
        let book = player_recipe_book(client.uuid);
        assert!(book.is_unlocked("fixture:one") && book.is_unlocked("fixture:two"));
        // An id no loaded datapack declares is skipped, matching vanilla's
        // `byKey` miss, and stays out of the book.
        assert!(!book.is_unlocked("fixture:absent"));
        let deadline = Instant::now() + std::time::Duration::from_millis(250);
        let (id, body) = read_packet(&mut rx, deadline).expect("0x41 ADD packet");
        assert_eq!(id, 0x41);
        let mut rest = &body[..];
        assert_eq!(
            decode_update_recipes_book(&mut rest)
                .expect("recipe book payload")
                .recipes,
            unlocked
        );

        *recipe_books().lock_unpoison() = saved_books;
        *recipe_ids().lock_unpoison() = saved_ids;
    }

    /// One result-slot take is one `Stats.ITEM_CRAFTED` counter for the taken
    /// item, keyed by the item registry id the 0x04 packet carries.
    #[test]
    fn crafted_take_counts_the_item_that_was_taken() {
        let _world = crate::world_guard();
        let (mut client, _rx) = crate::effect_tests::client_pair_with_eid(931_403);
        client.uuid = [0x43; 16];
        let client = Arc::new(client);
        let saved_stats =
            std::mem::take(&mut *player_stats().lock_unpoison());
        let saved_books =
            std::mem::take(&mut *recipe_books().lock_unpoison());
        let saved_ids = std::mem::take(&mut *recipe_ids().lock_unpoison());
        let Some(stick) = name_to_item("stick") else {
            return;
        };
        let Ok(stick_id) = i32::try_from(stick) else {
            return;
        };
        crafted_take_stats_and_unlock(&client, stick, 4);
        let counters = player_stats()
            .lock_unpoison()
            .get(&client.uuid)
            .cloned()
            .unwrap_or_default();
        assert_eq!(counters.get(StatCategory::Crafted, stick_id), 4);
        // An empty result stack earns nothing.
        crafted_take_stats_and_unlock(&client, 0, 4);
        assert_eq!(
            player_stats()
                .lock_unpoison()
                .get(&client.uuid)
                .cloned()
                .unwrap_or_default()
                .get(StatCategory::Crafted, 0),
            0
        );

        *player_stats().lock_unpoison() = saved_stats;
        *recipe_books().lock_unpoison() = saved_books;
        *recipe_ids().lock_unpoison() = saved_ids;
    }
}
