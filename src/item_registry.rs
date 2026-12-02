// Lane P5e (#217): version-neutral item facts keyed by registry name.
// Included from player_mechanisms.rs into the crate root (same flat scope - no
// `mod`), so every name it uses from the surrounding files resolves here.
//
// Numeric item ids shift between the 1.21.1 and 26.3 registries, so facts like
// max durability must be keyed by name: `max_durability_for_item_id` resolves
// the id to a name through the loaded registry table, then looks the name up.
// An id this table does not know - or a registry that was never loaded -
// answers None instead of a wrong durability.
//
// L4: the facts themselves are generated from the pinned 1.21.1 jar by
// `Extract.java` (`getMaxCount`, the default stack's `getMaxDamage`,
// `getEnchantability`, plus the instrument registry order) and written as
// `assets/item_facts_1211.json` by `build_vanilla_data.py`. Nothing here lists
// vanilla items by hand. A checkout without the generated file logs one line
// naming the generator and answers None / 0 instead of guessing.
//
// The same artifact carries the three gameplay components the combat and
// player lanes used to restate as hand tables: `attribute_modifiers` (weapon
// damage/speed and every armour piece's defence/toughness/knockback
// resistance), `food_effects` and `tools`. Each section is keyed by the item
// names the `items` rows carry, and every section is optional on parse, so a
// fixture or an older artifact without them still loads.

/// Registry-name ↔ id lookups for the fixtures that pin facts by name; the
/// numeric spelling resolves through the loaded registry table.
#[cfg(test)]
mod item_registry_test_support {
    use super::*;

    /// Registry item id -> item name, through the loaded registry table.
    pub(super) fn item_name(id: i32) -> Option<&'static str> {
        item_to_name(i64::from(id))
    }

    /// Durability by numeric registry id. Resolving through the name is the
    /// whole point: the same item keeps its durability when a registry rev
    /// shifts ids.
    pub(super) fn max_durability_for_item_id(id: i32) -> Option<u16> {
        item_name(id).and_then(max_durability_by_name)
    }
}

/// Item name -> registry id; an optional `minecraft:` prefix is stripped the
/// same way command arguments are.
#[cfg(test)]
fn item_id(name: &str) -> Option<i32> {
    name_to_item(name).and_then(|id| i32::try_from(id).ok())
}

const ITEM_FACTS_GENERATOR: &str = "tools/vanilla_data/gen_vanilla_data.sh";
const ITEM_FACTS_EXTRACTOR: &str = "tools/vanilla_data/Extract.java";
const ITEM_FACTS_FORMAT: f64 = 1.0;
const ITEM_FACTS_JAR_SHA1: &str = "59353fb40c36d304f2035d51e7d6e6baa98dc05c";
const ITEM_FACTS_MINECRAFT: &str = "1.21.1";

struct ItemFact {
    max_count: i32,
    max_damage: i32,
    enchantability: i32,
}

/// One `minecraft:attribute_modifiers` entry: the attribute registry name, the
/// modifier's own `Identifier`, its value, `Operation` and slot group. This is
/// the shape `ItemAttrSlotGroup`/`ItemAttrOp` (the wire vocabulary the
/// equipment path already speaks) consumes, so a consumer compares against the
/// same enums it applies modifiers with.
struct ItemAttributeModifierFact {
    /// Registry name, e.g. `minecraft:generic.attack_damage`.
    attribute: String,
    /// `ResourceLocation` of the modifier, e.g. `minecraft:base_attack_damage`.
    id: String,
    /// The modifier value exactly as the game holds it: a float vanilla widened,
    /// so attack speed -2.4 is -2.4000000953674316 here.
    amount: f64,
    operation: ItemAttrOp,
    slot: ItemAttrSlotGroup,
}

/// One `minecraft:food` effect entry: `FoodProperties.effects()` keeps the
/// `StatusEffectInstance` and the chance it is applied.
struct ItemFoodEffect {
    effect_id: String,
    duration_ticks: i32,
    amplifier: i32,
    probability: f32,
    ambient: bool,
    show_particles: bool,
    show_icon: bool,
}

/// One `minecraft:tool` rule: the block selector set, plus the speed and the
/// drop correctness the rule carries (both optional, which is how vanilla falls
/// through to the default speed and to `false`).
struct ItemToolRule {
    /// `#minecraft:mineable/pickaxe` for a tag reference (not expanded: the
    /// datapack carries the tag's membership) or explicit block names.
    blocks: Vec<String>,
    speed: Option<f32>,
    correct_for_drops: Option<bool>,
}

/// `Tool.defaultMiningSpeed()`, `Tool.damagePerBlock()` and `Tool.rules()` in
/// order: `Tool.getSpeed(state)` is the first rule that matches and carries a
/// speed, else the default, and `isCorrectForDrops` is the first rule that
/// matches and carries the flag, else `false`.
struct ItemToolSpec {
    default_mining_speed: f32,
    damage_per_block: i32,
    rules: Vec<ItemToolRule>,
}

/// `Item.canAttackBlock` as the item overrides it. The base implementation
/// answers `true`; `SwordItem`/`MaceItem`/`TridentItem` answer
/// `!player.isCreative()` and `DebugStickItem` answers `false` unconditionally.
/// An item absent from the section is the base `always` arm, so only the
/// restricting items are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemBlockAttackMode {
    /// `!player.isCreative()`: a survival/adventure player still breaks blocks.
    NotCreative,
    /// `false` for every player, creative included.
    Never,
}

impl ItemBlockAttackMode {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "not_creative" => ItemBlockAttackMode::NotCreative,
            "never" => ItemBlockAttackMode::Never,
            _ => return None,
        })
    }

    /// The `canAttackBlock` answer for a creative player.
    fn creative(self) -> bool {
        match self {
            ItemBlockAttackMode::NotCreative | ItemBlockAttackMode::Never => false,
        }
    }
}

struct ItemFacts {
    by_name: std::collections::HashMap<String, ItemFact>,
    /// Instrument registry names in raw-id order: the id `Holder<Instrument>`
    /// is written with is the index into this list.
    instruments: Vec<String>,
    /// `minecraft:attribute_modifiers`, keyed by the bare item path.
    attribute_modifiers: std::collections::HashMap<String, Vec<ItemAttributeModifierFact>>,
    /// `minecraft:food` effects, keyed by the bare item path.
    food_effects: std::collections::HashMap<String, Vec<ItemFoodEffect>>,
    /// `minecraft:tool`, keyed by the bare item path.
    tools: std::collections::HashMap<String, ItemToolSpec>,
    /// `Item.canAttackBlock` overrides, keyed by the bare item path. Absent is
    /// the base `true` arm.
    block_attack: std::collections::HashMap<String, ItemBlockAttackMode>,
    /// Equipment slot per wearable item, keyed by the bare item path: the
    /// `EquipmentSlot.getName()` spelling (`head`, `chest`, `legs`, `feet`,
    /// `offhand`, `body`). Absent means the item has no equipment slot, i.e.
    /// the game answers `mainhand` for it.
    equipment_slots: std::collections::HashMap<String, String>,
}

impl ItemFacts {
    /// Every component section is keyed by an item the `items` table carries; a
    /// row under any other name could never be reached through the name-keyed
    /// lookups, so it fails the load instead of becoming a silent miss.
    fn check_section_names(&self) -> Result<(), String> {
        let check = |section: &str, name: &str| {
            // Section keys carry the `minecraft:` prefix the `items` rows carry;
            // `by_name` is keyed by the bare path the accessors speak.
            if self.by_name.contains_key(item_fact_key(name)) {
                Ok(())
            } else {
                Err(format!(
                    "{section} names item {name}, which the items table lacks"
                ))
            }
        };
        for name in self.attribute_modifiers.keys() {
            check("attribute_modifiers", name)?;
        }
        for name in self.food_effects.keys() {
            check("food_effects", name)?;
        }
        for name in self.tools.keys() {
            check("tools", name)?;
        }
        for name in self.block_attack.keys() {
            check("block_attack", name)?;
        }
        for name in self.equipment_slots.keys() {
            check("equipment_slots", name)?;
        }
        Ok(())
    }
}

/// Facts are keyed by the bare item path: every in-tree caller speaks the
/// `item_to_name` spelling (`diamond_sword`), while data files and commands may
/// carry the `minecraft:` prefix.
fn item_fact_key(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

static ITEM_FACTS: std::sync::OnceLock<Option<ItemFacts>> = std::sync::OnceLock::new();

/// The pinned per-item facts for this version pack, or `None` when the pack
/// does not carry `item_facts` (the loader logged the file and the generator
/// once). Every lookup fails closed in that state instead of reading a stale
/// hand table.
fn item_facts() -> Option<&'static ItemFacts> {
    ITEM_FACTS.get_or_init(load_item_facts).as_ref()
}

fn load_item_facts() -> Option<ItemFacts> {
    let Some(bytes) = crate::structure_transform::pinned_data_bytes("assets/item_facts_1211.json")
    else {
        eprintln!(
            "megu-server: item facts: assets/item_facts_1211.json is missing; run `{}` \
             (`{}`) to generate the pinned per-item max count/max damage/enchantability table \
             and the instrument registry order. Until then those answers are unavailable",
            ITEM_FACTS_GENERATOR, ITEM_FACTS_EXTRACTOR,
        );
        return None;
    };
    match parse_item_facts(&bytes) {
        Ok(facts) => Some(facts),
        Err(error) => {
            eprintln!(
                "megu-server: item facts: {error}; regenerate assets/item_facts_1211.json with \
                 `{}`",
                ITEM_FACTS_GENERATOR,
            );
            None
        }
    }
}

/// Header checks keep a table from another jar or generator from being read as
/// the pinned build's rows; the raw ids are checked to be the contiguous
/// 0..n-1 registry so a shifted registry fails instead of mislabelling a row.
fn parse_item_facts(bytes: &[u8]) -> Result<ItemFacts, String> {
    use crate::json::{jarr, jnum, jstr};
    let doc = jparse(bytes).ok_or("not a JSON document")?;
    if jnum(&doc, "format") != Some(ITEM_FACTS_FORMAT) {
        return Err(format!(
            "format {:?} != {ITEM_FACTS_FORMAT}",
            jnum(&doc, "format")
        ));
    }
    if jstr(&doc, "minecraft").as_deref() != Some(ITEM_FACTS_MINECRAFT) {
        return Err(format!(
            "minecraft {:?} != {ITEM_FACTS_MINECRAFT}",
            jstr(&doc, "minecraft")
        ));
    }
    if jstr(&doc, "jar_sha1").as_deref() != Some(ITEM_FACTS_JAR_SHA1) {
        return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
    }
    if jstr(&doc, "extractor").as_deref() != Some(ITEM_FACTS_EXTRACTOR) {
        return Err(format!(
            "extractor {:?} != {ITEM_FACTS_EXTRACTOR}",
            jstr(&doc, "extractor")
        ));
    }
    let mut by_name = std::collections::HashMap::new();
    let mut expected_id = 0.0;
    for row in jarr(&doc, "items").ok_or("no items array")? {
        let fields = row.as_arr().ok_or("an item row is not an array")?;
        if fields.len() != 5 {
            return Err("an item row is not [id, name, max_count, max_damage, enchantability]".into());
        }
        if fields[0].num() != expected_id {
            return Err(format!(
                "item raw id {} is out of order at {expected_id}",
                fields[0].num()
            ));
        }
        expected_id += 1.0;
        let name = fields[1].str();
        if name.is_empty() {
            return Err(format!("item {} has an empty name", fields[0].num()));
        }
        let max_count = fields[2].num();
        let max_damage = fields[3].num();
        let enchantability = fields[4].num();
        if !(1.0..=99.0).contains(&max_count) {
            return Err(format!("item {name} max count {max_count} is out of range"));
        }
        if !(0.0..=65535.0).contains(&max_damage) {
            return Err(format!("item {name} max damage {max_damage} is out of range"));
        }
        if !(0.0..=100.0).contains(&enchantability) {
            return Err(format!(
                "item {name} enchantability {enchantability} is out of range"
            ));
        }
        let fact = ItemFact {
            max_count: max_count as i32,
            max_damage: max_damage as i32,
            enchantability: enchantability as i32,
        };
        if by_name
            .insert(item_fact_key(name).to_owned(), fact)
            .is_some()
        {
            return Err(format!("duplicate item name {name}"));
        }
    }
    if by_name.is_empty() {
        return Err("items is empty".to_string());
    }
    let mut instruments = Vec::new();
    let mut expected_instrument = 0.0;
    for row in jarr(&doc, "instruments").ok_or("no instruments array")? {
        let fields = row.as_arr().ok_or("an instrument row is not an array")?;
        if fields.len() != 2 {
            return Err("an instrument row is not [id, name]".to_string());
        }
        if fields[0].num() != expected_instrument {
            return Err(format!(
                "instrument raw id {} is out of order at {expected_instrument}",
                fields[0].num()
            ));
        }
        expected_instrument += 1.0;
        let name = fields[1].str();
        if name.is_empty() {
            return Err(format!(
                "instrument {} has an empty name",
                fields[0].num()
            ));
        }
        instruments.push(item_fact_key(name).to_owned());
    }
    if instruments.is_empty() {
        return Err("instruments is empty".to_string());
    }
    let facts = ItemFacts {
        by_name,
        instruments,
        attribute_modifiers: parse_attribute_modifiers(&doc)?,
        food_effects: parse_food_effects(&doc)?,
        tools: parse_tool_specs(&doc)?,
        block_attack: parse_block_attack(&doc)?,
        equipment_slots: parse_equipment_slots(&doc)?,
    };
    facts.check_section_names()?;
    Ok(facts)
}

fn item_fact(name: &str) -> Option<&'static ItemFact> {
    item_facts()?.by_name.get(item_fact_key(name))
}

/// The object sections of the artifact are `{ item name: [rows] }`. A section
/// that is absent is an empty one: the columns are additive, so an artifact
/// written before them (or a fixture carrying only `items`) still loads.
fn item_fact_section<'a>(
    doc: &'a crate::json::J,
    section: &str,
) -> Result<Option<&'a Vec<(String, crate::json::J)>>, String> {
    use crate::json::{js, J};
    match js(doc, section) {
        None => Ok(None),
        Some(J::Obj(pairs)) => Ok(Some(pairs)),
        Some(_) => Err(format!("{section} is not an object")),
    }
}

/// `minecraft:attribute_modifiers` per item, checked as an assembled set: an
/// amount that is not finite, an empty attribute or modifier id, or the same
/// attribute+modifier+operation+slot twice (which would double a bonus) fails
/// the load instead of being applied.
fn parse_attribute_modifiers(
    doc: &crate::json::J,
) -> Result<std::collections::HashMap<String, Vec<ItemAttributeModifierFact>>, String> {
    use crate::json::{jnum, jstr};
    let mut out = std::collections::HashMap::new();
    let Some(pairs) = item_fact_section(doc, "attribute_modifiers")? else {
        return Ok(out);
    };
    for (name, rows) in pairs {
        let rows = rows
            .as_arr()
            .ok_or_else(|| format!("{name} modifiers is not a list"))?;
        let mut parsed = Vec::with_capacity(rows.len());
        for row in rows {
            let attribute = jstr(row, "attribute").ok_or("a modifier has no attribute")?;
            let id = jstr(row, "id").ok_or("a modifier has no id")?;
            let amount = jnum(row, "amount").ok_or("a modifier has no amount")?;
            let operation = jstr(row, "operation")
                .as_deref()
                .and_then(ItemAttrOp::from_snbt);
            let Some(operation) = operation else {
                return Err(format!("item {name} names an unknown modifier operation"));
            };
            let slot = jstr(row, "slot")
                .as_deref()
                .and_then(ItemAttrSlotGroup::from_snbt);
            let Some(slot) = slot else {
                return Err(format!("item {name} names an unknown modifier slot group"));
            };
            parsed.push(ItemAttributeModifierFact {
                attribute,
                id,
                amount,
                operation,
                slot,
            });
        }
        for (index, modifier) in parsed.iter().enumerate() {
            if !modifier.amount.is_finite() {
                return Err(format!("item {name} has a non-finite modifier amount"));
            }
            if modifier.attribute.is_empty() || modifier.id.is_empty() {
                return Err(format!("item {name} has an unnamed modifier"));
            }
            if parsed[..index].iter().any(|held| {
                held.attribute == modifier.attribute
                    && held.id == modifier.id
                    && held.operation == modifier.operation
                    && held.slot == modifier.slot
            }) {
                return Err(format!("item {name} lists one modifier twice"));
            }
        }
        if !parsed.is_empty() && out.insert(item_fact_key(name).to_owned(), parsed).is_some() {
            return Err(format!("duplicate item name {name} in attribute_modifiers"));
        }
    }
    Ok(out)
}

/// `minecraft:food` effects per item. The probabilities are `f32` in the game
/// and the artifact keeps Float's own shortest spelling, so a cast here is the
/// value the eat path rolls against.
fn parse_food_effects(
    doc: &crate::json::J,
) -> Result<std::collections::HashMap<String, Vec<ItemFoodEffect>>, String> {
    use crate::json::{jbool, jnum, jstr};
    let mut out = std::collections::HashMap::new();
    let Some(pairs) = item_fact_section(doc, "food_effects")? else {
        return Ok(out);
    };
    for (name, rows) in pairs {
        let rows = rows
            .as_arr()
            .ok_or_else(|| format!("{name} food effects is not a list"))?;
        let mut parsed = Vec::with_capacity(rows.len());
        for row in rows {
            let effect_id = jstr(row, "effect_id").ok_or("a food effect has no effect id")?;
            let duration_ticks =
                jnum(row, "duration_ticks").ok_or("a food effect has no duration")? as i32;
            let amplifier = jnum(row, "amplifier").ok_or("a food effect has no amplifier")? as i32;
            let probability =
                jnum(row, "probability").ok_or("a food effect has no probability")? as f32;
            parsed.push(ItemFoodEffect {
                effect_id,
                duration_ticks,
                amplifier,
                probability,
                ambient: jbool(row, "ambient", false),
                show_particles: jbool(row, "show_particles", true),
                show_icon: jbool(row, "show_icon", true),
            });
        }
        for effect in &parsed {
            if effect.effect_id.is_empty() {
                return Err(format!("item {name} has an unnamed food effect"));
            }
            if effect.duration_ticks < 0 || effect.amplifier < 0 {
                return Err(format!("item {name} has a negative food effect field"));
            }
            if !(0.0..=1.0).contains(&effect.probability) {
                return Err(format!("item {name} has a food effect probability outside 0..=1"));
            }
        }
        if !parsed.is_empty() && out.insert(item_fact_key(name).to_owned(), parsed).is_some() {
            return Err(format!("duplicate item name {name} in food_effects"));
        }
    }
    Ok(out)
}

/// An optional number or boolean in a rule: absent and `null` both mean "the
/// rule does not carry it", which is how vanilla falls through.
fn optional_number(row: &crate::json::J, key: &str) -> Result<Option<f64>, String> {
    use crate::json::{js, J};
    match js(row, key) {
        None | Some(J::Null) => Ok(None),
        Some(J::Num(value)) => Ok(Some(*value)),
        Some(_) => Err(format!("rule field {key} is not a number")),
    }
}

/// `minecraft:tool` per item, with its rules in the order the game evaluates
/// them. A rule that names no block selector, or a speed/`damagePerBlock`
/// outside the vanilla domain, fails the load: a rule that can never match and
/// a negative rule speed both read as "the tool is slow here", silently.
fn parse_tool_specs(
    doc: &crate::json::J,
) -> Result<std::collections::HashMap<String, ItemToolSpec>, String> {
    use crate::json::{jarr, jf32, jint};
    let mut out = std::collections::HashMap::new();
    let Some(pairs) = item_fact_section(doc, "tools")? else {
        return Ok(out);
    };
    for (name, spec) in pairs {
        let default_mining_speed = jf32(spec, "default_mining_speed", 1.0);
        let damage_per_block = jint(spec, "damage_per_block", 0);
        let mut rules = Vec::new();
        if let Some(rows) = jarr(spec, "rules") {
            for row in rows {
                let blocks: Vec<String> = jarr(row, "blocks")
                    .ok_or_else(|| format!("item {name} has a tool rule without blocks"))?
                    .iter()
                    .map(|selector| selector.str().to_owned())
                    .collect();
                let speed = optional_number(row, "speed")?.map(|value| value as f32);
                let correct_for_drops =
                    optional_number(row, "correct_for_drops")?.map(|flag| flag != 0.0);
                rules.push(ItemToolRule {
                    blocks,
                    speed,
                    correct_for_drops,
                });
            }
        }
        let spec = ItemToolSpec {
            default_mining_speed,
            damage_per_block,
            rules,
        };
        if !spec.default_mining_speed.is_finite() || spec.default_mining_speed < 0.0 {
            return Err(format!("item {name} has an invalid default mining speed"));
        }
        if spec.damage_per_block < 0 {
            return Err(format!("item {name} has a negative damage per block"));
        }
        for rule in &spec.rules {
            if rule.blocks.is_empty() || rule.blocks.iter().any(|held| held.is_empty()) {
                return Err(format!("item {name} has a tool rule with no block selector"));
            }
            if rule
                .speed
                .is_some_and(|speed| !speed.is_finite() || speed < 0.0)
            {
                return Err(format!("item {name} has a tool rule with an invalid speed"));
            }
        }
        if out.insert(item_fact_key(name).to_owned(), spec).is_some() {
            return Err(format!("duplicate item name {name} in tools"));
        }
    }
    Ok(out)
}

/// `Item.canAttackBlock` overrides per item. The value is the predicate family
/// the extractor observed by calling the game's own method with a creative and
/// an on-foot player, so neither the override list nor its formula is restated
/// here. An unknown name fails the load instead of reading as `always`.
fn parse_block_attack(
    doc: &crate::json::J,
) -> Result<std::collections::HashMap<String, ItemBlockAttackMode>, String> {
    let mut out = std::collections::HashMap::new();
    let Some(pairs) = item_fact_section(doc, "block_attack")? else {
        return Ok(out);
    };
    for (name, mode) in pairs {
        let Some(mode) = ItemBlockAttackMode::from_name(mode.str()) else {
            return Err(format!("item {name} names an unknown canAttackBlock mode"));
        };
        if out.insert(item_fact_key(name).to_owned(), mode).is_some() {
            return Err(format!("duplicate item name {name} in block_attack"));
        }
    }
    Ok(out)
}

/// `EquipmentSlot.getName()` spellings a wearable item can answer. `head`,
/// `chest`, `legs` and `feet` are the four armour slots, `offhand` is the shield
/// and `body` is the wolf/horse armour and the carpet slot. `mainhand` is the
/// answer for every item that is not equippable, so it is never a row.
const EQUIPMENT_SLOT_NAMES: [&str; 6] = ["head", "chest", "legs", "feet", "offhand", "body"];

/// Equipment slot per wearable item. The value is the game's own
/// `EquipmentSlot.getName()`, so a slot this client has no vocabulary for fails
/// the load instead of being mapped onto a neighbour.
fn parse_equipment_slots(
    doc: &crate::json::J,
) -> Result<std::collections::HashMap<String, String>, String> {
    let mut out = std::collections::HashMap::new();
    let Some(pairs) = item_fact_section(doc, "equipment_slots")? else {
        return Ok(out);
    };
    for (name, slot) in pairs {
        let slot = slot.str();
        if !EQUIPMENT_SLOT_NAMES.contains(&slot) {
            return Err(format!(
                "item {name} names an unknown equipment slot {slot:?}"
            ));
        }
        if out
            .insert(item_fact_key(name).to_owned(), slot.to_owned())
            .is_some()
        {
            return Err(format!("duplicate item name {name} in equipment_slots"));
        }
    }
    Ok(out)
}

/// `minecraft:max_damage` for the item, from the pinned per-item table.
/// `None` when the item is undamageable: every vanilla item without a damage
/// component answers 0, and a 0 durability is "no durability bar", not a
/// damageable item with zero uses.
fn max_durability_by_name(name: &str) -> Option<u16> {
    let damage = item_fact(name)?.max_damage;
    u16::try_from(damage).ok().filter(|value| *value > 0)
}

/// `Item.getEnchantability()` for the item, from the pinned per-item table.
/// L3's enchantment algorithms read this instead of a tier table.
pub(crate) fn item_enchantability_value(name: &str) -> Option<i32> {
    Some(item_fact(name)?.enchantability)
}

/// `Item.getMaxCount()` for the item, from the pinned per-item table.
pub(crate) fn item_max_stack_size(name: &str) -> Option<i32> {
    Some(item_fact(name)?.max_count)
}

// The three gameplay-component lookups. Their consumers are `combat_and_health.rs` (weapon
// damage/attack speed, armour rows, food effects) and `player_mechanisms.rs` (`tool` mining
// speed), all in this flat crate scope. The parse and its validation are live either way: a
// malformed section fails the load instead of surfacing as a silent `None` later.

/// `minecraft:attribute_modifiers` of the item, in component order: every
/// weapon's `generic.attack_damage`/`generic.attack_speed` and every armour
/// piece's `generic.armor`/`generic.armor_toughness`/
/// `generic.knockback_resistance`.
pub(crate) fn item_attribute_modifiers(name: &str) -> Option<&'static [ItemAttributeModifierFact]> {
    Some(
        item_facts()?
            .attribute_modifiers
            .get(item_fact_key(name))?
            .as_slice(),
    )
}

/// The `minecraft:food` effects of the item, in `FoodProperties.effects()`
/// order — the order the eat path applies them in. `None` for an item whose
/// `minecraft:food` component carries none.
pub(crate) fn item_food_effects(name: &str) -> Option<&'static [ItemFoodEffect]> {
    Some(
        item_facts()?
            .food_effects
            .get(item_fact_key(name))?
            .as_slice(),
    )
}

/// The `minecraft:tool` spec of the item: default mining speed, damage per
/// block and the ordered block rules `Tool.getSpeed` walks.
pub(crate) fn item_tool_spec(name: &str) -> Option<&'static ItemToolSpec> {
    item_facts()?.tools.get(item_fact_key(name))
}

/// `Item.canAttackBlock`'s creative answer for the item: `false` only for an
/// item whose override rejects a creative player (`SwordItem`, `MaceItem`,
/// `TridentItem`, `DebugStickItem`), `true` for the base arm and for every item
/// that does not override. An unloaded artifact answers `true`, the base
/// behavior, instead of denying a break.
pub(crate) fn item_can_attack_block_in_creative(name: &str) -> bool {
    item_facts()
        .and_then(|facts| facts.block_attack.get(item_fact_key(name)))
        .copied()
        .is_none_or(ItemBlockAttackMode::creative)
}

/// API pin: the dig gate in `src/play_protocol.rs` calls this lookup before a
/// creative instant break, so the signature is frozen here while that call and
/// this table are reviewed separately.
const _: fn(&str) -> bool = item_can_attack_block_in_creative;

/// Raw registry id of an instrument (`minecraft:ponder_goat_horn`), which is
/// the id `Holder<Instrument>` is written with. `None` when the item-facts
/// table is absent or names no such instrument.
pub(crate) fn instrument_registry_id(name: &str) -> Option<i64> {
    let bare = item_fact_key(name);
    item_facts()?
        .instruments
        .iter()
        .position(|held| held == bare)
        .map(|index| index as i64)
}

/// Equipment slot of the item (`head`, `chest`, `legs`, `feet`, `offhand`,
/// `body`), from the pinned `equipment_slots` section. `None` for an item that
/// is not wearable: the game answers `mainhand` for it, which is the absence of
/// an equipment slot, not a slot of its own. The answer comes from
/// `Equipment.fromStack(defaultStack).getSlotType()`, so armour, elytra, the
/// carved pumpkin and the skulls, the shield, wolf/horse armour and the carpet's
/// `body` slot are all answered by the same game predicate.
///
/// API pin: the armour-slot classification in `src/menus_and_items.rs`
/// (`armor_slot_for`, a hand-written helmet/chestplate/leggings/boots name list)
/// moves onto this lookup, so the signature is frozen here while that call and
/// this table are reviewed separately.
pub(crate) fn item_equipment_slot(item_name: &str) -> Option<&'static str> {
    item_facts()?
        .equipment_slots
        .get(item_fact_key(item_name))
        .map(String::as_str)
}

const _: fn(&str) -> Option<&'static str> = item_equipment_slot;

// ---- sound-event and sculk-vibration facts (`assets/sound_facts_1211.json`) ------------------
//
// Two registries megu used to restate as hand tables: `minecraft:sound_event` (its raw id is the
// zero-based ordinal `Registry.writeById` writes as `id + 1`, i.e. what a client decodes for a
// holder-form sound packet - the 30-entry table in `client-app/src/sound_assets.rs` is a subset
// and the `sound_id` table in `src/play_protocol.rs` drifted by eight entries) and
// `VibrationSystem.VIBRATION_FREQUENCY_FOR_EVENT` (the 30-event frequency table in
// `src/redstone.rs`). Both are generated from the pinned 1.21.1 jar by `Extract.java` and written
// by `build_vanilla_data.py`; nothing here lists a sound or a game event by hand.

const SOUND_FACTS_ASSET: &str = "assets/sound_facts_1211.json";
const SOUND_FACTS_FORMAT: f64 = 1.0;
const SOUND_FACTS_JAR_SHA1: &str = ITEM_FACTS_JAR_SHA1;
const SOUND_FACTS_MINECRAFT: &str = ITEM_FACTS_MINECRAFT;
const SOUND_FACTS_EXTRACTOR: &str = ITEM_FACTS_EXTRACTOR;

struct SoundFacts {
    /// `sound_events[ordinal]` is the event name without its `minecraft:` prefix
    /// (`entity.player.levelup`), in registry raw-id order.
    sound_events: Vec<String>,
    /// Event name -> zero-based ordinal, the reverse of `sound_events`.
    sound_event_ids: std::collections::HashMap<String, u32>,
    /// `GameEvent` registry name without the prefix (`step`) -> the sculk
    /// vibration frequency `getGameEventFrequency` answers for it. An absent
    /// event is frequency 0, the map's default ("no vibration").
    game_event_frequencies: std::collections::HashMap<String, u8>,
}

static SOUND_FACTS: std::sync::OnceLock<Option<SoundFacts>> = std::sync::OnceLock::new();

fn sound_facts() -> Option<&'static SoundFacts> {
    SOUND_FACTS.get_or_init(load_sound_facts).as_ref()
}

fn load_sound_facts() -> Option<SoundFacts> {
    let Some(bytes) = crate::structure_transform::pinned_data_bytes(SOUND_FACTS_ASSET) else {
        eprintln!(
            "megu-server: sound facts: {SOUND_FACTS_ASSET} is missing; run `{}` (`{}`) to \
             generate the pinned sound-event registry and sculk vibration frequencies. Until \
             then numeric sound ids and vibration frequencies are unavailable",
            ITEM_FACTS_GENERATOR, ITEM_FACTS_EXTRACTOR,
        );
        return None;
    };
    match parse_sound_facts(&bytes) {
        Ok(facts) => Some(facts),
        Err(error) => {
            eprintln!(
                "megu-server: sound facts: {error}; regenerate {SOUND_FACTS_ASSET} with `{}`",
                ITEM_FACTS_GENERATOR,
            );
            None
        }
    }
}

/// Header checks keep a table from another jar or generator from being read as
/// the pinned build's rows; the sound-event ordinals are checked to be the
/// contiguous 0..n-1 registry so a shifted registry fails instead of
/// mislabelling every event past the shift.
fn parse_sound_facts(bytes: &[u8]) -> Result<SoundFacts, String> {
    use crate::json::{jarr, jnum, jstr};
    let doc = jparse(bytes).ok_or("not a JSON document")?;
    if jnum(&doc, "format") != Some(SOUND_FACTS_FORMAT) {
        return Err(format!(
            "format {:?} != {SOUND_FACTS_FORMAT}",
            jnum(&doc, "format")
        ));
    }
    if jstr(&doc, "minecraft").as_deref() != Some(SOUND_FACTS_MINECRAFT) {
        return Err(format!(
            "minecraft {:?} != {SOUND_FACTS_MINECRAFT}",
            jstr(&doc, "minecraft")
        ));
    }
    if jstr(&doc, "jar_sha1").as_deref() != Some(SOUND_FACTS_JAR_SHA1) {
        return Err("jar_sha1 is not the pinned 1.21.1 server jar".to_string());
    }
    if jstr(&doc, "extractor").as_deref() != Some(SOUND_FACTS_EXTRACTOR) {
        return Err(format!(
            "extractor {:?} != {SOUND_FACTS_EXTRACTOR}",
            jstr(&doc, "extractor")
        ));
    }
    let mut sound_events = Vec::new();
    let mut sound_event_ids = std::collections::HashMap::new();
    for (ordinal, row) in jarr(&doc, "sound_events")
        .ok_or("no sound_events array")?
        .iter()
        .enumerate()
    {
        let name = row.str();
        if name.is_empty() {
            return Err(format!("sound event {ordinal} has an empty name"));
        }
        // The artifact keys the table by the bare path; a `minecraft:` prefix or
        // a stray namespace here would never be reachable through a lookup.
        if name.contains(':') {
            return Err(format!("sound event {ordinal} is not a bare path: {name}"));
        }
        if sound_event_ids
            .insert(name.to_owned(), ordinal as u32)
            .is_some()
        {
            return Err(format!("duplicate sound event name {name}"));
        }
        sound_events.push(name.to_owned());
    }
    if sound_events.is_empty() {
        return Err("sound_events is empty".to_string());
    }
    let mut game_event_frequencies = std::collections::HashMap::new();
    let Some(pairs) = item_fact_section(&doc, "game_event_frequencies")? else {
        return Err("no game_event_frequencies section".to_string());
    };
    for (name, frequency) in pairs {
        if name.contains(':') || name.is_empty() {
            return Err(format!(
                "game event {name:?} is not a bare registry path"
            ));
        }
        let frequency = frequency.num();
        // 0 is the map's default ("no vibration") and 15 the loudest resonance,
        // so a row outside 1..=15 is not a frequency the game holds.
        if !(1.0..=15.0).contains(&frequency) || frequency.fract() != 0.0 {
            return Err(format!(
                "game event {name} vibration frequency {frequency} is out of range"
            ));
        }
        if game_event_frequencies
            .insert(name.to_owned(), frequency as u8)
            .is_some()
        {
            return Err(format!("duplicate game event name {name}"));
        }
    }
    if game_event_frequencies.is_empty() {
        return Err("game_event_frequencies is empty".to_string());
    }
    Ok(SoundFacts {
        sound_events,
        sound_event_ids,
        game_event_frequencies,
    })
}

/// Zero-based `minecraft:sound_event` ordinal of the named event, which is the
/// id `Registry.writeById` writes as `ordinal + 1`. `None` when the sound-facts
/// artifact is unloaded or names no such event, and for an event whose id the
/// table does not carry.
///
/// API pin: the `/playsound` numeric sender in `src/play_protocol.rs` and the
/// client's holder-form decoder both resolve through this lookup, so the
/// signature is frozen here while those call sites and this table are reviewed
/// separately.
pub(crate) fn sound_event_id_by_name(name: &str) -> Option<u32> {
    sound_facts()?
        .sound_event_ids
        .get(item_fact_key(name))
        .copied()
}

const _: fn(&str) -> Option<u32> = sound_event_id_by_name;

/// The sculk vibration frequency `VibrationSystem.getGameEventFrequency` answers
/// for the `GameEvent` (`step` -> 1). `None` when the sound-facts artifact is
/// unloaded or the event has no vibration: the map's default is frequency 0,
/// which is "no vibration" rather than a frequency.
///
/// API pin: the sculk sensor/frequency path in `src/redstone.rs`
/// (`rs_sculk_frequency`, a 30-event hand table) moves onto this lookup, so the
/// signature is frozen here while that call and this table are reviewed
/// separately.
pub(crate) fn game_event_vibration_frequency(name: &str) -> Option<u8> {
    sound_facts()?
        .game_event_frequencies
        .get(item_fact_key(name))
        .copied()
}

const _: fn(&str) -> Option<u8> = game_event_vibration_frequency;

/// The `minecraft:sound_event` registry names in ordinal order: `names[ordinal]`
/// is the event a holder-form sound packet's id decodes to, the direction
/// [`sound_event_id_by_name`] reverses.
///
/// API pin: the numeric `sound_id` table in `src/play_protocol.rs` (which carries
/// `writeById` holder numbers, `ordinal + 1`) and the holder-form diagnostics
/// move onto this table, so the accessor is frozen here while those call sites
/// and this table are reviewed separately.
pub(crate) fn sound_event_names() -> Option<&'static [String]> {
    Some(sound_facts()?.sound_events.as_slice())
}

const _: fn() -> Option<&'static [String]> = sound_event_names;

/// Test hook: `true` when the pinned artifact loaded, `false` (with one line
/// naming the generator) in a checkout that has not run the extractor. Tests
/// that assert vanilla item facts read them through the production loader, so
/// they skip instead of failing in a stripped checkout.
#[cfg(test)]
fn item_facts_test_ready() -> bool {
    if item_facts().is_some() {
        return true;
    }
    eprintln!(
        "skipping an item-facts assertion: run `{ITEM_FACTS_GENERATOR}` to generate \
         assets/item_facts_1211.json"
    );
    false
}

#[cfg(test)]
const _: fn() -> bool = item_facts_test_ready;

#[cfg(test)]
mod p5e_parity_item_tests {
    use super::item_registry_test_support::{item_name, max_durability_for_item_id};
    use super::*;

    #[test]
    fn p5e_parity_durability_covers_every_1211_tool_tier() {
        if !item_facts_test_ready() {
            return;
        }
        for (tier, durability) in [
            ("wooden", 59),
            ("stone", 131),
            ("iron", 250),
            ("golden", 32),
            ("diamond", 1_561),
            ("netherite", 2_031),
        ] {
            for kind in ["sword", "pickaxe", "axe", "shovel", "hoe"] {
                assert_eq!(
                    max_durability_by_name(&format!("{tier}_{kind}")),
                    Some(durability),
                    "{tier}_{kind}"
                );
            }
        }
        // The `minecraft:` prefix must not change the answer.
        assert_eq!(max_durability_by_name("minecraft:iron_hoe"), Some(250));
    }

    #[test]
    fn p5e_parity_durability_covers_every_1211_armor_set() {
        if !item_facts_test_ready() {
            return;
        }
        for (material, multi) in [
            ("leather", 5u16),
            ("chainmail", 15),
            ("iron", 15),
            ("golden", 7),
            ("diamond", 33),
            ("netherite", 37),
        ] {
            for (piece, base) in [
                ("helmet", 11u16),
                ("chestplate", 16),
                ("leggings", 15),
                ("boots", 13),
            ] {
                assert_eq!(
                    max_durability_by_name(&format!("{material}_{piece}")),
                    Some(multi * base),
                    "{material}_{piece}"
                );
            }
        }
        assert_eq!(max_durability_by_name("turtle_helmet"), Some(275));
    }

    #[test]
    fn p5e_parity_durability_covers_named_1211_damageable_items() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, durability) in [
            ("shears", 238),
            ("flint_and_steel", 64),
            ("fishing_rod", 64),
            ("carrot_on_a_stick", 25),
            ("warped_fungus_on_a_stick", 100),
            ("bow", 384),
            ("crossbow", 465),
            ("trident", 250),
            ("mace", 500),
            ("shield", 336),
            ("brush", 64),
            ("elytra", 432),
            ("wolf_armor", 64),
        ] {
            assert_eq!(max_durability_by_name(name), Some(durability), "{name}");
        }
        // Undamageable items and non-items have no durability at all.
        assert_eq!(max_durability_by_name("stone"), None);
        assert_eq!(max_durability_by_name("air"), None);
        assert_eq!(max_durability_by_name("definitely_not_an_item"), None);
    }

    /// The value the enchantment algorithms need is the jar's
    /// `getEnchantability()`, not a derived tier guess: tools and armour from
    /// the same material answer differently.
    #[test]
    fn p5e_parity_enchantability_comes_from_the_item_table() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, value) in [
            ("wooden_sword", 15),
            ("stone_pickaxe", 5),
            ("iron_axe", 14),
            ("golden_hoe", 22),
            ("diamond_shovel", 10),
            ("netherite_sword", 15),
            ("leather_helmet", 15),
            ("chainmail_chestplate", 12),
            ("iron_leggings", 9),
            ("golden_boots", 25),
            ("diamond_helmet", 10),
            ("turtle_helmet", 9),
            ("book", 1),
            ("bow", 1),
            ("crossbow", 1),
            ("fishing_rod", 1),
            ("trident", 1),
            ("mace", 15),
            ("stone", 0),
        ] {
            assert_eq!(item_enchantability_value(name), Some(value), "{name}");
        }
    }

    /// Stack caps are registry facts too: the hand-written id ranges in
    /// `item_stack_max` are now only the no-artifact fallback.
    #[test]
    fn p5e_parity_max_stack_comes_from_the_item_table() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, value) in [
            ("stone", 64),
            ("oak_sign", 16),
            ("diamond_sword", 1),
            ("water_bucket", 1),
            ("ender_pearl", 16),
            ("bundle", 1),
        ] {
            assert_eq!(item_max_stack_size(name), Some(value), "{name}");
        }
        assert_eq!(item_max_stack_size("definitely_not_an_item"), None);
    }

    #[test]
    fn p5e_parity_instrument_ids_come_from_the_registry_order() {
        if !item_facts_test_ready() {
            return;
        }
        let facts = item_facts().expect("item facts");
        for (index, name) in facts.instruments.iter().enumerate() {
            assert_eq!(
                instrument_registry_id(name),
                Some(index as i64),
                "{name} at {index}"
            );
        }
        // A bare and a namespaced spelling are the same entry.
        if let Some(first) = facts.instruments.first() {
            assert_eq!(
                instrument_registry_id(&format!("minecraft:{first}")),
                Some(0)
            );
        }
        assert_eq!(instrument_registry_id("definitely_not_an_instrument"), None);
    }

    #[test]
    fn p5e_parity_item_id_lookup_resolves_through_the_registry_table() {
        // `mace` is a 1.21 item added late in the table; `stone` is id 1.
        assert_eq!(item_id("stone"), Some(1));
        assert_eq!(item_id("minecraft:mace"), Some(1093));
        assert_eq!(item_name(1), Some("stone"));
        assert_eq!(item_name(item_id("mace").unwrap()), Some("mace"));
        assert_eq!(item_name(-1), None);
        assert_eq!(item_name(i32::MAX), None);
    }

    #[test]
    fn p5e_parity_durability_by_id_matches_the_name_lookup() {
        if !item_facts_test_ready() {
            return;
        }
        for name in [
            "diamond_pickaxe",
            "golden_chestplate",
            "netherite_boots",
            "crossbow",
            "mace",
            "wolf_armor",
            "brush",
            "elytra",
        ] {
            let id = item_id(name).expect(name);
            assert_eq!(
                max_durability_for_item_id(id),
                max_durability_by_name(name),
                "{name}"
            );
        }
        // An id with no name, and a named but undamageable item, both fail closed.
        assert_eq!(max_durability_for_item_id(-1), None);
        assert_eq!(max_durability_for_item_id(item_id("stone").unwrap()), None);
    }
}

#[cfg(test)]
mod pinned_item_component_facts_tests {
    use super::*;

    /// The production loader on the shipped artifact, not just the accessors: a
    /// parse error leaves `item_facts()` empty, which the accessor tests below
    /// read as "no artifact" and skip. This one fails instead, and it pins that
    /// the three sections really were parsed out of the file this build ships.
    #[test]
    fn pinned_artifact_parses_through_the_production_loader() {
        let path = "assets/item_facts_1211.json";
        let Some(bytes) = crate::structure_transform::pinned_data_bytes(path) else {
            eprintln!("skipping: no pinned item facts artifact ({path})");
            return;
        };
        let facts = parse_item_facts(&bytes).unwrap_or_else(|error| panic!("{path}: {error}"));
        assert!(item_facts().is_some(), "the loader must publish the parsed facts");
        assert_eq!(facts.attribute_modifiers.len(), 62, "items with attribute modifiers");
        assert_eq!(facts.food_effects.len(), 7, "items with food effects");
        assert_eq!(facts.tools.len(), 33, "items with a tool spec");
        // Every section key is a row of the item table, under the bare path the
        // accessors speak, so a lookup cannot miss for a prefix reason.
        for name in facts.attribute_modifiers.keys() {
            assert!(facts.by_name.contains_key(name), "{name} is not an item row");
        }
    }

    /// The attack `attribute_modifiers` of every sword tier and the mace, as
    /// `Player.attack` reads them (`ATTACK_DAMAGE` is the base 1.0 plus this
    /// modifier). The attack speed value is a float vanilla widened, so it is
    /// compared with a float32-sized tolerance rather than a round decimal.
    #[test]
    fn pinned_weapon_modifiers_match_the_1211_jar() {
        if !item_facts_test_ready() {
            return;
        }
        for (name, damage, speed) in [
            ("wooden_sword", 3.0, -2.4),
            ("stone_sword", 4.0, -2.4),
            ("iron_sword", 5.0, -2.4),
            ("golden_sword", 3.0, -2.4),
            ("diamond_sword", 6.0, -2.4),
            ("netherite_sword", 7.0, -2.4),
            ("mace", 5.0, -3.4),
        ] {
            let modifiers = item_attribute_modifiers(name).expect(name);
            let attack_damage = modifiers
                .iter()
                .find(|m| m.attribute == "minecraft:generic.attack_damage")
                .unwrap_or_else(|| panic!("{name} has no attack damage modifier"));
            assert_eq!(attack_damage.amount, damage, "{name} attack damage");
            assert_eq!(attack_damage.id, "minecraft:base_attack_damage", "{name}");
            assert_eq!(attack_damage.operation, ItemAttrOp::AddValue, "{name}");
            assert_eq!(attack_damage.slot, ItemAttrSlotGroup::MainHand, "{name}");
            let attack_speed = modifiers
                .iter()
                .find(|m| m.attribute == "minecraft:generic.attack_speed")
                .unwrap_or_else(|| panic!("{name} has no attack speed modifier"));
            assert!(
                (attack_speed.amount - speed).abs() < 1.0e-6,
                "{name} attack speed {} != {speed}",
                attack_speed.amount
            );
        }
        // The band this replaces decided by numeric id: a name the table does
        // not know answers None instead of a neighbouring tier's damage.
        assert_eq!(
            item_attribute_modifiers("minecraft:netherite_sword").map(|modifiers| modifiers.len()),
            Some(2)
        );
        assert!(item_attribute_modifiers("stick").is_none());
        assert!(item_attribute_modifiers("definitely_not_an_item").is_none());
    }

    /// Armour defence/toughness/knockback resistance as `LivingEntity` reads
    /// them, for every material and the two odd pieces (`turtle_helmet`,
    /// `wolf_armor`). Every armour piece answers its own modifiers; the hand
    /// table these replace also had to special-case "no explicit component".
    #[test]
    fn pinned_armour_modifiers_match_the_1211_jar() {
        if !item_facts_test_ready() {
            return;
        }
        let defence = |name: &str, attribute: &str| -> Option<f64> {
            item_attribute_modifiers(name)?
                .iter()
                .find(|m| m.attribute == attribute)
                .map(|m| m.amount)
        };
        for (material, helmet, chest, legs, boots, toughness) in [
            ("leather", 1.0, 3.0, 2.0, 1.0, 0.0),
            ("chainmail", 2.0, 5.0, 4.0, 1.0, 0.0),
            ("iron", 2.0, 6.0, 5.0, 2.0, 0.0),
            ("golden", 2.0, 5.0, 3.0, 1.0, 0.0),
            ("diamond", 3.0, 8.0, 6.0, 3.0, 2.0),
            ("netherite", 3.0, 8.0, 6.0, 3.0, 3.0),
        ] {
            for (piece, armor) in [
                ("helmet", helmet),
                ("chestplate", chest),
                ("leggings", legs),
                ("boots", boots),
            ] {
                let name = format!("{material}_{piece}");
                assert_eq!(
                    defence(&name, "minecraft:generic.armor"),
                    Some(armor),
                    "{name} armor"
                );
                assert_eq!(
                    defence(&name, "minecraft:generic.armor_toughness"),
                    Some(toughness),
                    "{name} toughness"
                );
            }
        }
        let chestplate =
            item_attribute_modifiers("netherite_chestplate").expect("netherite chestplate");
        assert!(
            chestplate
                .iter()
                .all(|m| m.slot == ItemAttrSlotGroup::Chest),
            "a chestplate modifier outside the chest slot"
        );
        let knockback = chestplate
            .iter()
            .find(|m| m.attribute == "minecraft:generic.knockback_resistance")
            .expect("netherite chestplate knockback resistance");
        assert!((knockback.amount - 0.1).abs() < 1.0e-6, "{}", knockback.amount);
        assert_eq!(
            defence("turtle_helmet", "minecraft:generic.armor"),
            Some(2.0)
        );
        assert_eq!(
            item_attribute_modifiers("turtle_helmet").expect("turtle helmet")[0].slot,
            ItemAttrSlotGroup::Head
        );
        assert_eq!(defence("wolf_armor", "minecraft:generic.armor"), Some(11.0));
        // An item with no armour modifiers at all is not an armour piece.
        assert!(item_attribute_modifiers("elytra").is_none());
    }

    /// `FoodProperties.effects()` in list order, which is the order the eat path
    /// applies them in (a fixed order, not sorted).
    #[test]
    fn pinned_food_effects_match_the_1211_jar() {
        if !item_facts_test_ready() {
            return;
        }
        let enchanted =
            item_food_effects("enchanted_golden_apple").expect("enchanted golden apple");
        assert_eq!(
            enchanted
                .iter()
                .map(|e| (e.effect_id.as_str(), e.duration_ticks, e.amplifier, e.probability))
                .collect::<Vec<_>>(),
            vec![
                ("minecraft:regeneration", 400, 1, 1.0),
                ("minecraft:resistance", 6_000, 0, 1.0),
                ("minecraft:fire_resistance", 6_000, 0, 1.0),
                ("minecraft:absorption", 2_400, 3, 1.0),
            ]
        );
        assert!(enchanted
            .iter()
            .all(|e| !e.ambient && e.show_particles && e.show_icon));
        let pufferfish = item_food_effects("pufferfish").expect("pufferfish");
        assert_eq!(
            pufferfish
                .iter()
                .map(|e| (e.effect_id.as_str(), e.duration_ticks, e.amplifier))
                .collect::<Vec<_>>(),
            vec![
                ("minecraft:poison", 1_200, 1),
                ("minecraft:hunger", 300, 2),
                ("minecraft:nausea", 300, 0),
            ]
        );
        // A food item that carries no effect answers no list, and a non-food item
        // never has one: the old table returned a static slice for both.
        let potato = item_food_effects("poisonous_potato").expect("poisonous potato");
        assert_eq!(potato.len(), 1);
        assert!((potato[0].probability - 0.6).abs() < 1.0e-6, "{}", potato[0].probability);
        assert!(item_food_effects("apple").is_none());
        assert!(item_food_effects("stone").is_none());
    }

    /// `Tool.getSpeed`/`isCorrectForDrops`: the first matching rule that carries
    /// the value wins, `defaultMiningSpeed` is the fallback, and a rule with no
    /// flag never decides correctness.
    #[test]
    fn pinned_tool_specs_match_the_1211_jar() {
        if !item_facts_test_ready() {
            return;
        }
        let pickaxe = item_tool_spec("netherite_pickaxe").expect("netherite pickaxe");
        assert_eq!(pickaxe.default_mining_speed, 1.0);
        assert_eq!(pickaxe.damage_per_block, 1);
        let mineable = pickaxe
            .rules
            .iter()
            .find(|rule| rule.blocks.iter().any(|b| b == "#minecraft:mineable/pickaxe"))
            .expect("netherite pickaxe mineable rule");
        assert_eq!(mineable.speed, Some(9.0));
        assert_eq!(mineable.correct_for_drops, Some(true));

        let sword = item_tool_spec("diamond_sword").expect("diamond sword");
        assert_eq!(sword.default_mining_speed, 1.0);
        assert_eq!(sword.damage_per_block, 2);
        let cobweb = sword
            .rules
            .iter()
            .find(|rule| rule.blocks.iter().any(|b| b == "minecraft:cobweb"))
            .expect("diamond sword cobweb rule");
        assert_eq!(cobweb.speed, Some(15.0));
        assert_eq!(cobweb.correct_for_drops, Some(true));
        let efficient = sword
            .rules
            .iter()
            .find(|rule| rule.blocks.iter().any(|b| b == "#minecraft:sword_efficient"))
            .expect("diamond sword sword_efficient rule");
        assert_eq!(efficient.speed, Some(1.5));
        assert_eq!(efficient.correct_for_drops, None);

        // The tier speeds the string table restated: each comes from the tool's
        // own rule now, and the golden/netherite swap it had is gone.
        for (name, speed) in [
            ("wooden_pickaxe", 2.0),
            ("stone_pickaxe", 4.0),
            ("iron_pickaxe", 6.0),
            ("golden_pickaxe", 12.0),
            ("diamond_pickaxe", 8.0),
            ("netherite_pickaxe", 9.0),
        ] {
            let spec = item_tool_spec(name).unwrap_or_else(|| panic!("{name} has no tool spec"));
            let rule = spec
                .rules
                .iter()
                .find(|rule| rule.blocks.iter().any(|b| b == "#minecraft:mineable/pickaxe"))
                .unwrap_or_else(|| panic!("{name} has no pickaxe rule"));
            assert_eq!(rule.speed, Some(speed), "{name}");
        }
        assert!(item_tool_spec("stick").is_none());
    }

    /// The component sections are additive: an artifact that predates them (the
    /// shape every stripped fixture in the tree carries) parses, and a malformed
    /// section fails the load instead of being read as "no modifiers".
    #[test]
    fn pinned_component_sections_are_additive_and_fail_closed() {
        // The smallest artifact the loader accepts: one item row and one instrument. Each case
        // below appends the one section it is about, so a failure names that section.
        let header = format!(
            concat!(
                r#"{{"format":1.0,"minecraft":"1.21.1","jar_sha1":"{}","#,
                r#""extractor":"{}","items":[[0,"minecraft:test_item",64,0,0]],"#,
                r#""instruments":[[0,"minecraft:test_instrument"]]"#
            ),
            ITEM_FACTS_JAR_SHA1, ITEM_FACTS_EXTRACTOR
        );
        // One `attribute_modifiers` entry, with the slot and operation a case varies.
        let modifier = |slot: &str, operation: &str| {
            format!(
                concat!(
                    r#"{{"attribute":"minecraft:generic.armor","#,
                    r#""id":"minecraft:armor.helmet","amount":2.0,"#,
                    r#""operation":"{operation}","slot":"{slot}"}}"#
                ),
                operation = operation,
                slot = slot,
            )
        };

        let pre_component = format!("{header}}}");
        let facts =
            parse_item_facts(pre_component.as_bytes()).expect("a pre-component artifact parses");
        assert!(facts.attribute_modifiers.is_empty());
        assert!(facts.food_effects.is_empty());
        assert!(facts.tools.is_empty());
        assert_eq!(facts.by_name.len(), 1);

        let with_modifier = format!(
            r#"{header},"attribute_modifiers":{{"minecraft:test_item":[{}]}}}}"#,
            modifier("head", "add_value")
        );
        let facts =
            parse_item_facts(with_modifier.as_bytes()).expect("a component artifact parses");
        assert_eq!(facts.attribute_modifiers.len(), 1);
        assert_eq!(
            facts.attribute_modifiers["test_item"][0].slot,
            ItemAttrSlotGroup::Head
        );

        // The same modifier twice would double the bonus it grants.
        let doubled = format!(
            r#"{header},"attribute_modifiers":{{"minecraft:test_item":[{},{}]}}}}"#,
            modifier("head", "add_value"),
            modifier("head", "add_value")
        );
        assert!(parse_item_facts(doubled.as_bytes()).is_err());

        // A slot group or an operation the equipment path cannot name.
        for (slot, operation) in [("elbow", "add_value"), ("head", "multiply_everything")] {
            let unknown = format!(
                r#"{header},"attribute_modifiers":{{"minecraft:test_item":[{}]}}}}"#,
                modifier(slot, operation)
            );
            assert!(
                parse_item_facts(unknown.as_bytes()).is_err(),
                "{slot}/{operation} must not parse"
            );
        }

        // A tool rule that can never match, and a food probability outside 0..=1.
        let empty_rule = format!(
            concat!(
                r#"{header},"tools":{{"minecraft:test_item":{{"default_mining_speed":1.0,"#,
                r#""damage_per_block":1,"rules":[{{"blocks":[],"speed":null,"#,
                r#""correct_for_drops":null}}]}}}}}}"#
            ),
            header = header,
        );
        assert!(parse_item_facts(empty_rule.as_bytes()).is_err());
        let bad_chance = format!(
            concat!(
                r#"{header},"food_effects":{{"minecraft:test_item":["#,
                r#"{{"effect_id":"minecraft:poison","duration_ticks":100,"#,
                r#""amplifier":0,"probability":1.5,"ambient":false,"#,
                r#""show_particles":true,"show_icon":true}}]}}}}"#
            ),
            header = header,
        );
        assert!(parse_item_facts(bad_chance.as_bytes()).is_err());

        // A `canAttackBlock` mode the game does not produce, and a keyed item
        // the table lacks, both fail the load instead of reading as `always`.
        let known_mode = format!(
            r#"{header},"block_attack":{{"minecraft:test_item":"never"}}}}"#
        );
        let facts = parse_item_facts(known_mode.as_bytes()).expect("a known mode parses");
        assert_eq!(facts.block_attack["test_item"], ItemBlockAttackMode::Never);
        let unknown_mode = format!(
            r#"{header},"block_attack":{{"minecraft:test_item":"sometimes"}}}}"#
        );
        assert!(parse_item_facts(unknown_mode.as_bytes()).is_err());
        let unknown_item = format!(
            r#"{header},"block_attack":{{"minecraft:missing_item":"never"}}}}"#
        );
        assert!(parse_item_facts(unknown_item.as_bytes()).is_err());
    }
}

#[cfg(test)]
mod sound_facts_and_equipment_slot_tests {
    use super::*;

    /// The smallest artifact `parse_sound_facts` accepts, so each case below
    /// varies one thing and a failure names that check.
    fn sound_fixture(events: &str, frequencies: &str) -> String {
        format!(
            concat!(
                r#"{{"format":1.0,"minecraft":"1.21.1","jar_sha1":"{}","#,
                r#""extractor":"{}","sound_events":{events},"#,
                r#""game_event_frequencies":{frequencies}}}"#
            ),
            ITEM_FACTS_JAR_SHA1,
            ITEM_FACTS_EXTRACTOR,
            events = events,
            frequencies = frequencies,
        )
    }

    #[test]
    fn sound_facts_parse_keeps_the_registry_order_and_fails_closed() {
        let facts = parse_sound_facts(
            sound_fixture(
                r#"["ambient.cave","entity.player.levelup"]"#,
                r#"{"step":1,"explode":15}"#,
            )
            .as_bytes(),
        )
        .expect("a pinned artifact parses");
        // The array index is the ordinal: `sound_event_ids` is its reverse.
        assert_eq!(facts.sound_events, ["ambient.cave", "entity.player.levelup"]);
        assert_eq!(facts.sound_event_ids["entity.player.levelup"], 1);
        // The reverse map is keyed by the bare path the artifact writes.
        assert_eq!(facts.sound_event_ids["ambient.cave"], 0);
        assert_eq!(facts.sound_event_ids.len(), 2);
        assert_eq!(facts.game_event_frequencies["explode"], 15);

        // A name a lookup can never be called with, a repeated name, and an
        // empty name all fail instead of shifting the ordinals past them.
        for events in [
            r#"["minecraft:ambient.cave"]"#,
            r#"["ambient.cave","ambient.cave"]"#,
            r#"["ambient.cave",""]"#,
            r#"[]"#,
        ] {
            assert!(
                parse_sound_facts(sound_fixture(events, r#"{"step":1}"#).as_bytes()).is_err(),
                "{events} must not parse"
            );
        }
        // 0 is the map's default and 15 the loudest resonance, so neither a
        // stored 0, an out-of-range frequency nor a fractional one is a row.
        for frequencies in [r#"{"step":0}"#, r#"{"explode":16}"#, r#"{"step":1.5}"#, r#"{}"#] {
            assert!(
                parse_sound_facts(sound_fixture(r#"["ambient.cave"]"#, frequencies).as_bytes())
                    .is_err(),
                "{frequencies} must not parse"
            );
        }
        // Another jar's registry, a missing section and broken JSON.
        let foreign = sound_fixture(r#"["ambient.cave"]"#, r#"{"step":1}"#)
            .replace(ITEM_FACTS_JAR_SHA1, "0000000000000000000000000000000000000000");
        assert!(parse_sound_facts(foreign.as_bytes()).is_err());
        let missing = format!(
            concat!(
                r#"{{"format":1.0,"minecraft":"1.21.1","jar_sha1":"{}","#,
                r#""extractor":"{}","sound_events":["ambient.cave"]}}"#
            ),
            ITEM_FACTS_JAR_SHA1, ITEM_FACTS_EXTRACTOR
        );
        assert!(parse_sound_facts(missing.as_bytes()).is_err());
        assert!(parse_sound_facts(&b"not json"[..]).is_err());
    }

    /// Test hook: `true` when the pinned artifacts loaded, `false` (one line
    /// naming the generator) in a checkout that has not run the extractor.
    fn artifacts_ready() -> bool {
        if item_facts().is_some() && sound_facts().is_some() {
            return true;
        }
        eprintln!(
            "skipping a sound/equipment assertion: run `{ITEM_FACTS_GENERATOR}` to generate \
             assets/item_facts_1211.json and assets/sound_facts_1211.json"
        );
        false
    }

    #[test]
    fn sound_event_ids_are_the_ordinals_a_client_decodes() {
        if !artifacts_ready() {
            return;
        }
        // `Registry.writeById` writes `ordinal + 1`, so the ordinal is what the
        // client hands to `sound_name_for_id`.
        for (name, ordinal) in [
            ("ambient.cave", 7),
            ("block.note_block.harp", 992),
            ("entity.player.levelup", 1114),
            ("block.stone.break", 1361),
            ("ui.button.click", 1427),
            ("event.mob_effect.raid_omen", 1610),
        ] {
            assert_eq!(sound_event_id_by_name(name), Some(ordinal), "{name}");
            // The `minecraft:` prefix is stripped the way commands spell it.
            assert_eq!(
                sound_event_id_by_name(&format!("minecraft:{name}")),
                Some(ordinal),
                "{name}"
            );
        }
        assert_eq!(sound_event_id_by_name("megu.no_such_sound"), None);
        let names = sound_event_names().expect("the sound-facts artifact loaded");
        assert_eq!(names.len(), 1611, "1.21.1 registers 1611 sound events");
        for (ordinal, name) in names.iter().enumerate().take(1611) {
            assert_eq!(sound_event_id_by_name(name), Some(ordinal as u32), "{name}");
        }
    }

    #[test]
    fn vibration_frequencies_are_the_sculk_sensors_answers() {
        if !artifacts_ready() {
            return;
        }
        for (event, frequency) in [
            ("step", 1u8),
            ("hit_ground", 2),
            ("instrument_play", 3),
            ("elytra_glide", 4),
            ("equip", 5),
            ("entity_damage", 7),
            ("eat", 8),
            ("container_close", 9),
            ("container_open", 10),
            ("block_change", 11),
            ("block_destroy", 12),
            ("block_place", 13),
            ("lightning_strike", 14),
            ("explode", 15),
            ("resonate_15", 15),
        ] {
            assert_eq!(game_event_vibration_frequency(event), Some(frequency), "{event}");
        }
        // The map's default is 0, which is "no vibration" rather than a row: a
        // `GameEvent` it does not carry answers `None` here.
        for event in [
            "shriek",
            "item_interact_start",
            "jukebox_play",
            "sculk_sensor_tendrils_clicking",
            "megu.no_such_event",
        ] {
            assert_eq!(game_event_vibration_frequency(event), None, "{event}");
        }
    }

    #[test]
    fn equipment_slots_are_the_equipment_predicate_answers() {
        if !artifacts_ready() {
            return;
        }
        for (item, slot) in [
            ("diamond_helmet", "head"),
            ("netherite_chestplate", "chest"),
            ("iron_leggings", "legs"),
            ("golden_boots", "feet"),
            ("carved_pumpkin", "head"),
            ("zombie_head", "head"),
            ("elytra", "chest"),
            ("shield", "offhand"),
            ("wolf_armor", "body"),
            ("white_carpet", "body"),
            ("diamond_horse_armor", "body"),
            ("turtle_helmet", "head"),
        ] {
            assert_eq!(item_equipment_slot(item), Some(slot), "{item}");
            assert_eq!(
                item_equipment_slot(&format!("minecraft:{item}")),
                Some(slot),
                "{item}"
            );
        }
        // `mainhand` is what a non-equippable item falls back to, i.e. no slot.
        for item in ["diamond_sword", "diamond_pickaxe", "saddle", "apple", "stone"] {
            assert_eq!(item_equipment_slot(item), None, "{item}");
        }
    }

    #[test]
    fn equipment_slots_parse_fails_closed() {
        let header = format!(
            concat!(
                r#""format":1.0,"minecraft":"1.21.1","jar_sha1":"{}","#,
                r#""extractor":"{}","items":[[0,"minecraft:test_item",64,0,0]],"#,
                r#""instruments":[[0,"minecraft:test_instrument"]]"#
            ),
            ITEM_FACTS_JAR_SHA1, ITEM_FACTS_EXTRACTOR
        );
        let known = format!(
            r#"{{{header},"equipment_slots":{{"minecraft:test_item":"head"}}}}"#
        );
        let facts = parse_item_facts(known.as_bytes()).expect("a known slot parses");
        assert_eq!(facts.equipment_slots["test_item"], "head");
        // A slot the client has no vocabulary for, `mainhand` and a keyed item
        // the table lacks all fail instead of being mapped onto a neighbour.
        for section in [
            r#"{"minecraft:test_item":"elbow"}"#,
            r#"{"minecraft:test_item":"mainhand"}"#,
            r#"{"minecraft:missing_item":"head"}"#,
        ] {
            let body = format!(r#"{{{header},"equipment_slots":{section}}}"#);
            assert!(
                parse_item_facts(body.as_bytes()).is_err(),
                "{section} must not parse"
            );
        }
    }
}
