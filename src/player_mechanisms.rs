// R7 GP-5: player mechanisms for Java Edition 1.21.1.
// Included at the crate root by main.rs.

// Lane P5e: name-keyed item registry facts (#217) and the typed block entity
// models (#216) share this file's flat crate-root scope, the same way
// commands_core.rs includes datapack.rs.
include!("item_registry.rs");
include!("block_entity.rs");

fn count_enchanting_bookshelves(
    (x, y, z): (i32, i32, i32),
    mut is_bookshelf: impl FnMut(i32, i32, i32) -> bool,
    mut transmits_power: impl FnMut(i32, i32, i32) -> bool,
) -> i32 {
    let mut count = 0;
    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx.abs() != 2 && dz.abs() != 2 {
                continue;
            }
            for dy in 0..=1 {
                // Java integer division truncates toward zero for negative offsets.
                if is_bookshelf(x + dx, y + dy, z + dz)
                    && transmits_power(x + dx / 2, y + dy, z + dz / 2)
                {
                    count += 1;
                }
            }
        }
    }
    // `EnchantmentMenu` counts every valid shelf; the 15-shelf cap belongs to
    // `EnchantmentHelper.getEnchantmentCost` (see `enchantment_cost`), so the
    // scan reports the true count instead of stopping at the cap.
    count
}

fn enchantment_cost(
    rng: &mut generation_math::Lcg,
    slot: usize,
    bookshelves: i32,
    enchantability: i32,
) -> i32 {
    if enchantability <= 0 || slot >= 3 {
        return 0;
    }
    let shelves = bookshelves.clamp(0, 15);
    let base = rng.next_bound(8) + 1 + (shelves >> 1) + rng.next_bound(shelves + 1);
    match slot {
        0 => (base / 3).max(1),
        1 => base * 2 / 3 + 1,
        _ => base.max(shelves * 2),
    }
}

#[derive(Clone, Copy)]
enum EnchantmentItems {
    Armor,
    Head,
    Chest,
    Legs,
    Feet,
    Sword,
    SharpWeapon,
    Weapon,
    FireAspect,
    Mining,
    MiningLoot,
    Bow,
    Crossbow,
    Fishing,
    Trident,
    Mace,
    Durable,
    Equippable,
    Vanishing,
}

impl EnchantmentItems {
    fn contains(self, item: &str) -> bool {
        let armor = armor_parts(item).is_some();
        let tool = tool_parts(item).map(|(_, kind)| kind);
        let sword = tool == Some("sword");
        let axe = tool == Some("axe");
        let mining_tool = tool.is_some() && !sword;
        let skull = matches!(
            item,
            "player_head"
                | "creeper_head"
                | "zombie_head"
                | "skeleton_skull"
                | "wither_skeleton_skull"
                | "dragon_head"
                | "piglin_head"
        );
        match self {
            Self::Armor => armor,
            Self::Head => armor && item.ends_with("_helmet"),
            Self::Chest => armor && item.ends_with("_chestplate"),
            Self::Legs => armor && item.ends_with("_leggings"),
            Self::Feet => armor && item.ends_with("_boots"),
            Self::Sword => sword,
            Self::SharpWeapon => sword || axe,
            Self::Weapon => sword || axe || item == "mace",
            Self::FireAspect => sword || item == "mace",
            Self::Mining => mining_tool || item == "shears",
            Self::MiningLoot => mining_tool,
            Self::Bow => item == "bow",
            Self::Crossbow => item == "crossbow",
            Self::Fishing => item == "fishing_rod",
            Self::Trident => item == "trident",
            Self::Mace => item == "mace",
            Self::Durable => {
                armor
                    || sword
                    || mining_tool
                    || matches!(
                        item,
                        "elytra"
                            | "shield"
                            | "bow"
                            | "crossbow"
                            | "trident"
                            | "flint_and_steel"
                            | "shears"
                            | "brush"
                            | "fishing_rod"
                            | "carrot_on_a_stick"
                            | "warped_fungus_on_a_stick"
                            | "mace"
                    )
            }
            Self::Equippable => armor || skull || matches!(item, "elytra" | "carved_pumpkin"),
            Self::Vanishing => {
                Self::Durable.contains(item)
                    || skull
                    || matches!(item, "compass" | "carved_pumpkin")
            }
        }
    }
}

fn armor_parts(item: &str) -> Option<(&str, &str)> {
    let (material, piece) = item.split_once('_')?;
    if item == "turtle_helmet"
        || (matches!(
            material,
            "leather" | "chainmail" | "iron" | "golden" | "diamond" | "netherite"
        ) && matches!(piece, "helmet" | "chestplate" | "leggings" | "boots"))
    {
        Some((material, piece))
    } else {
        None
    }
}

fn tool_parts(item: &str) -> Option<(&str, &str)> {
    let (tier, kind) = item.split_once('_')?;
    if matches!(
        tier,
        "wooden" | "stone" | "iron" | "golden" | "diamond" | "netherite"
    ) && matches!(kind, "sword" | "pickaxe" | "axe" | "shovel" | "hoe")
    {
        Some((tier, kind))
    } else {
        None
    }
}

/// `Item.getEnchantability()` from the pinned per-item facts
/// (`assets/item_facts_1211.json`). The old tier table is gone: a material's
/// tool and armour values differ (iron 14 vs 9, golden 22 vs 25), and the jar
/// answers every item, including books, bows and modded items.
pub(crate) fn item_enchantability(item: &str) -> i32 {
    item_enchantability_value(item).unwrap_or(0)
}

#[derive(Clone, Copy)]
struct EnchantmentRule {
    name: &'static str,
    supported: EnchantmentItems,
    primary: EnchantmentItems,
    max_level: i32,
    anvil_cost: i32,
    table_weight: i32,
    min_cost: [i32; 2],
    max_cost: [i32; 2],
}

const fn enchantment_rule(
    name: &'static str,
    supported: EnchantmentItems,
    primary: EnchantmentItems,
    (max_level, anvil_cost, table_weight): (i32, i32, i32),
    [min_base, min_step, max_base, max_step]: [i32; 4],
) -> EnchantmentRule {
    EnchantmentRule {
        name,
        supported,
        primary,
        max_level,
        anvil_cost,
        table_weight,
        min_cost: [min_base, min_step],
        max_cost: [max_base, max_step],
    }
}

// The table candidates are ordered by the 1.21.1 tag in_enchanting_table.
// The trailing entries have zero table weight and can only be combined here.
#[rustfmt::skip]
const PLAYER_ENCHANTMENT_RULES: &[EnchantmentRule] = {
    use EnchantmentItems::*;
    &[
        // Name, supported items, primary items, (maximum level, anvil cost, weight),
        // [minimum base, minimum step, maximum base, maximum step].
        enchantment_rule("protection", Armor, Armor, (4, 1, 10), [1, 11, 12, 11]),
        enchantment_rule("fire_protection", Armor, Armor, (4, 2, 5), [10, 8, 18, 8]),
        enchantment_rule("feather_falling", Feet, Feet, (4, 2, 5), [5, 6, 11, 6]),
        enchantment_rule("blast_protection", Armor, Armor, (4, 4, 2), [5, 8, 13, 8]),
        enchantment_rule("projectile_protection", Armor, Armor, (4, 2, 5), [3, 6, 9, 6]),
        enchantment_rule("respiration", Head, Head, (3, 4, 2), [10, 10, 40, 10]),
        enchantment_rule("aqua_affinity", Head, Head, (1, 4, 2), [1, 0, 41, 0]),
        enchantment_rule("thorns", Armor, Chest, (3, 8, 1), [10, 20, 60, 20]),
        enchantment_rule("depth_strider", Feet, Feet, (3, 4, 2), [10, 10, 25, 10]),
        enchantment_rule("sharpness", SharpWeapon, Sword, (5, 1, 10), [1, 11, 21, 11]),
        enchantment_rule("smite", Weapon, Sword, (5, 2, 5), [5, 8, 25, 8]),
        enchantment_rule("bane_of_arthropods", Weapon, Sword, (5, 2, 5), [5, 8, 25, 8]),
        enchantment_rule("knockback", Sword, Sword, (2, 2, 5), [5, 20, 55, 20]),
        enchantment_rule("fire_aspect", FireAspect, Sword, (2, 4, 2), [10, 20, 60, 20]),
        enchantment_rule("looting", Sword, Sword, (3, 4, 2), [15, 9, 65, 9]),
        enchantment_rule("sweeping_edge", Sword, Sword, (3, 4, 2), [5, 9, 20, 9]),
        enchantment_rule("efficiency", Mining, Mining, (5, 1, 10), [1, 10, 51, 10]),
        enchantment_rule("silk_touch", MiningLoot, MiningLoot, (1, 8, 1), [15, 0, 65, 0]),
        enchantment_rule("unbreaking", Durable, Durable, (3, 2, 5), [5, 8, 55, 8]),
        enchantment_rule("fortune", MiningLoot, MiningLoot, (3, 4, 2), [15, 9, 65, 9]),
        enchantment_rule("power", Bow, Bow, (5, 1, 10), [1, 10, 16, 10]),
        enchantment_rule("punch", Bow, Bow, (2, 4, 2), [12, 20, 37, 20]),
        enchantment_rule("flame", Bow, Bow, (1, 4, 2), [20, 0, 50, 0]),
        enchantment_rule("infinity", Bow, Bow, (1, 8, 1), [20, 0, 50, 0]),
        enchantment_rule("luck_of_the_sea", Fishing, Fishing, (3, 4, 2), [15, 9, 65, 9]),
        enchantment_rule("lure", Fishing, Fishing, (3, 4, 2), [15, 9, 65, 9]),
        enchantment_rule("loyalty", Trident, Trident, (3, 2, 5), [12, 7, 50, 0]),
        enchantment_rule("impaling", Trident, Trident, (5, 4, 2), [1, 8, 21, 8]),
        enchantment_rule("riptide", Trident, Trident, (3, 4, 2), [17, 7, 50, 0]),
        enchantment_rule("channeling", Trident, Trident, (1, 8, 1), [25, 0, 50, 0]),
        enchantment_rule("multishot", Crossbow, Crossbow, (1, 4, 2), [20, 0, 50, 0]),
        enchantment_rule("quick_charge", Crossbow, Crossbow, (3, 2, 5), [12, 20, 50, 0]),
        enchantment_rule("piercing", Crossbow, Crossbow, (4, 1, 10), [1, 10, 50, 0]),
        enchantment_rule("density", Mace, Mace, (5, 2, 5), [5, 8, 25, 8]),
        enchantment_rule("breach", Mace, Mace, (4, 4, 2), [15, 9, 65, 9]),
        enchantment_rule("binding_curse", Equippable, Equippable, (1, 8, 0), [25, 0, 50, 0]),
        enchantment_rule("frost_walker", Feet, Feet, (2, 4, 0), [10, 10, 25, 10]),
        enchantment_rule("mending", Durable, Durable, (1, 4, 0), [25, 0, 75, 0]),
        enchantment_rule("soul_speed", Feet, Feet, (3, 8, 0), [10, 10, 25, 10]),
        enchantment_rule("swift_sneak", Legs, Legs, (3, 8, 0), [25, 25, 75, 25]),
        enchantment_rule("vanishing_curse", Vanishing, Vanishing, (1, 8, 0), [25, 0, 50, 0]),
        enchantment_rule("wind_burst", Mace, Mace, (3, 4, 0), [15, 9, 65, 9]),
    ]
};

// ---------- datapack-first enchantment rule resolution ----------

/// One `EnchantmentRule` row overlaid with the loaded
/// `data/*/enchantment/*.json` definition. Every datapack field wins over the
/// hardcoded 1.21.1 table; `None` lists mean no datapack entry governs this
/// enchantment, so the table row below stays authoritative — the stripped
/// clean-room fallback used when no vanilla datapack/JAR is loaded.
struct ResolvedEnchantmentRule {
    table_weight: i32,
    anvil_cost: i32,
    max_level: i32,
    min_cost: [i32; 2],
    max_cost: [i32; 2],
    supported_items: Option<Vec<String>>,
    primary_items: Option<Vec<String>>,
}

fn resolved_enchantment_rule(rule: &EnchantmentRule) -> ResolvedEnchantmentRule {
    let mut resolved = ResolvedEnchantmentRule {
        table_weight: rule.table_weight,
        anvil_cost: rule.anvil_cost,
        max_level: rule.max_level,
        min_cost: rule.min_cost,
        max_cost: rule.max_cost,
        supported_items: None,
        primary_items: None,
    };
    let Some(id) = enchant_id(rule.name) else {
        return resolved;
    };
    let Some((weight, anvil_cost, max_level, supported_items, raw)) =
        loaded_enchantment(id, |entry| {
            (
                entry.weight,
                entry.anvil_cost,
                entry.max_level,
                entry.supported_items.clone(),
                entry.raw.clone(),
            )
        })
    else {
        if vanilla_datapack_loaded() {
            // Loaded packs are authoritative: an enchantment with no
            // datapack entry has no table weight and cannot be applied.
            resolved.table_weight = 0;
            resolved.anvil_cost = 0;
            resolved.max_level = 0;
            resolved.supported_items = Some(Vec::new());
        }
        return resolved;
    };
    resolved.table_weight = weight.clamp(0, i64::from(i32::MAX)) as i32;
    resolved.anvil_cost = anvil_cost.clamp(0, i64::from(i32::MAX)) as i32;
    resolved.max_level = max_level.clamp(0, i64::from(i32::MAX)) as i32;
    resolved.supported_items = Some(supported_items);
    // `primary_items`, `min_cost` and `max_cost` are not parsed into the
    // typed entry, so they are read out of the verbatim body here.
    if let Some(j) = jparse(raw.as_bytes()) {
        if j.get("primary_items").is_some() {
            resolved.primary_items = Some(dyn_jstr_list(&j, "primary_items"));
        }
        // {"base": N, "per_level_above_first": M} level-based values.
        if let Some(min_cost) = j.get("min_cost") {
            resolved.min_cost = [
                dpj_i32(min_cost, "base"),
                dpj_i32(min_cost, "per_level_above_first"),
            ];
        }
        if let Some(max_cost) = j.get("max_cost") {
            resolved.max_cost = [
                dpj_i32(max_cost, "base"),
                dpj_i32(max_cost, "per_level_above_first"),
            ];
        }
    }
    resolved
}

fn resolved_enchantment_min_cost(id: i64, level: i64) -> i64 {
    let lv = level.max(1);
    if let Some(raw) = loaded_enchantment(id, |entry| entry.raw.clone()) {
        if let Some(j) = jparse(raw.as_bytes()) {
            if let Some(min_cost) = j.get("min_cost") {
                let base = i64::from(dpj_i32(min_cost, "base"));
                let per_level = i64::from(dpj_i32(min_cost, "per_level_above_first"));
                return base + per_level * (lv - 1);
            }
        }
    }
    let (base, per_level) = enchant_name(id)
        .and_then(|name| {
            let bare = name.strip_prefix("minecraft:").unwrap_or(name);
            PLAYER_ENCHANTMENT_RULES
                .iter()
                .find(|rule| rule.name == bare)
                .map(|rule| (i64::from(rule.min_cost[0]), i64::from(rule.min_cost[1])))
        })
        .unwrap_or((1, 10));
    base + per_level * (lv - 1)
}

/// Membership test for a datapack `supported_items`/`primary_items` list:
/// `#tag` members expand through the loaded `item` tags, plain ids compare
/// against the item's namespaced id.
fn datapack_item_list_contains(members: &[String], item: &str) -> bool {
    members.iter().any(|member| match member.strip_prefix('#') {
        Some(tag) => datapack_tag_contains("item", &dp_norm_id(tag), &dp_norm_id(item)),
        None => dp_bare_id(member) == item,
    })
}

/// Whether `item` can receive `rule`'s enchantment — `primary` asks for the
/// enchanting-table list, otherwise the anvil `supported_items` list.
/// Vanilla's optional `primary_items` defaults to `supported_items`.
fn resolved_rule_accepts(
    resolved: &ResolvedEnchantmentRule,
    rule: &EnchantmentRule,
    item: &str,
    primary: bool,
) -> bool {
    let list = if primary {
        resolved
            .primary_items
            .as_ref()
            .or(resolved.supported_items.as_ref())
    } else {
        resolved.supported_items.as_ref()
    };
    match list {
        Some(items) => datapack_item_list_contains(items, item),
        None => {
            if vanilla_datapack_loaded() {
                return false;
            }
            if primary {
                rule.primary.contains(item)
            } else {
                rule.supported.contains(item)
            }
        }
    }
}

/// Whether `rule` can come out of the enchanting table at all. A loaded
/// datapack entry gates on `minecraft:in_enchanting_table` tag membership —
/// the datapack `weight` alone would wrongly admit treasure enchantments —
/// while the stripped fallback keeps the table's zero-weight exclusions.
fn resolved_rule_in_table(rule: &EnchantmentRule, resolved: &ResolvedEnchantmentRule) -> bool {
    if resolved.table_weight <= 0 {
        return false;
    }
    if resolved.supported_items.is_some() {
        return datapack_tag_contains(
            "enchantment",
            "minecraft:in_enchanting_table",
            &dp_norm_id(rule.name),
        );
    }
    !vanilla_datapack_loaded()
}

/// Player inventory slots that make up a 1.21.1 `EquipmentSlotGroup` name
/// for enchantment-effect reads. `held` is the main-hand hotbar index;
/// `body` and `saddle` never map onto a player inventory.
fn equipment_group_inv_slots(group: &str, held: i16) -> Vec<i16> {
    match group {
        "any" => vec![5, 6, 7, 8, 36 + held, 45],
        "hand" => vec![36 + held, 45],
        "mainhand" => vec![36 + held],
        "offhand" => vec![45],
        "armor" => vec![5, 6, 7, 8],
        "head" => vec![5],
        "chest" => vec![6],
        "legs" => vec![7],
        "feet" => vec![8],
        _ => Vec::new(),
    }
}

/// Inventory slots an enchantment's effect is read from. The loaded
/// datapack `slots` list wins; `fallback` keeps the stripped fixture on the
/// hardcoded vanilla slot.
fn enchant_effect_inv_slots(id: i64, held: i16, fallback: &[i16]) -> Vec<i16> {
    if let Some(groups) = loaded_enchantment(id, |entry| entry.slots.clone()) {
        let mut out = Vec::new();
        for group in &groups {
            out.extend(equipment_group_inv_slots(group, held));
        }
        return out;
    }
    if vanilla_datapack_loaded() {
        return Vec::new();
    }
    fallback.to_vec()
}

/// One entry of a loaded enchantment's `effects."minecraft:attributes"` list
/// (vanilla `EnchantmentEffectComponents.ATTRIBUTES`, one
/// `EnchantmentAttributeEffect` per entry): the attribute it targets, the
/// modifier id that keys it on the attribute instance and the amount it adds at
/// the level it was read at.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EnchantmentAttributeEffect {
    /// Namespaced attribute id the effect targets (`attribute`).
    pub(crate) attribute: String,
    /// `AttributeModifier` id the effect installs (`id`), which is also what
    /// keeps a client-side copy of the same effect from stacking.
    pub(crate) modifier: String,
    /// Evaluated `amount`.
    pub(crate) amount: f64,
    /// `operation`.
    pub(crate) operation: ItemAttrOp,
}

/// The effect-component key that carries attribute modifiers. Other `effects`
/// keys (`minecraft:tick`, `minecraft:location_changed`, …) drive particles,
/// sounds and conditional effects, never an unconditional attribute modifier.
const ENCHANT_EFFECT_ATTRIBUTES: &str = "minecraft:attributes";

/// Vanilla `LevelBasedValue` formulas an attribute effect can carry, kept as
/// the formula so a level is an input instead of a parsed value: a bare number
/// is a constant, `minecraft:linear` is
/// `base + per_level_above_first * (level - 1)`, `minecraft:constant` carries
/// `value` and `minecraft:fraction` divides its two nested formulas — which is
/// how `sweeping_edge.json` spells `(level + 1) / (level + 2)`. A variant this
/// reader has no formula for drops its effect instead of guessing a value.
#[derive(Clone, Debug, PartialEq)]
enum LevelBasedAmount {
    Constant(f64),
    Linear {
        base: f64,
        step: f64,
    },
    Fraction {
        numerator: Box<LevelBasedAmount>,
        denominator: Box<LevelBasedAmount>,
    },
}

impl LevelBasedAmount {
    /// `LevelBasedValue.calculate(level)`.
    fn at(&self, level: i64) -> f64 {
        match self {
            Self::Constant(value) => *value,
            Self::Linear { base, step } => base + step * level.saturating_sub(1).max(0) as f64,
            Self::Fraction {
                numerator,
                denominator,
            } => {
                let denominator = denominator.at(level);
                if denominator == 0.0 {
                    0.0
                } else {
                    numerator.at(level) / denominator
                }
            }
        }
    }

    fn parse(j: &J) -> Option<Self> {
        match j {
            J::Num(n) => Some(Self::Constant(*n)),
            J::Obj(_) => match j.get("type").map(|t| t.str()) {
                Some("minecraft:linear") => Some(Self::Linear {
                    base: j.get("base").map_or(0.0, J::num),
                    step: j.get("per_level_above_first").map_or(0.0, J::num),
                }),
                Some("minecraft:constant") => j.get("value").map(|v| Self::Constant(v.num())),
                Some("minecraft:fraction") => Some(Self::Fraction {
                    numerator: Box::new(Self::parse(j.get("numerator")?)?),
                    denominator: Box::new(Self::parse(j.get("denominator")?)?),
                }),
                _ => None,
            },
            _ => None,
        }
    }
}

/// One parsed `effects.minecraft:attributes` entry: the level-independent
/// shape of an `EnchantmentAttributeEffect`.
#[derive(Clone, Debug)]
struct EnchantmentAttributeEffectDef {
    attribute: String,
    modifier: String,
    operation: ItemAttrOp,
    amount: LevelBasedAmount,
}

/// The parsed `effects` block of one loaded enchantment body, which is what
/// vanilla's `EnchantmentEffectComponents` hangs every gameplay effect off.
///
/// `values` is keyed by the component id the pack itself spells — the map is
/// generic because `EnchantmentHelper` reads one component at a time
/// (`minecraft:damage` via `modifyDamage`, `minecraft:damage_protection` via
/// `getDamageProtection`, `minecraft:armor_effectiveness` via
/// `modifyArmorEffectiveness`,
/// `minecraft:smash_damage_per_fallen_block` via `modifyFallBasedDamage`, …),
/// so a datapack edit to any of them moves every reader instead of only the
/// ones this struct happens to name.
#[derive(Clone, Debug, Default)]
struct EnchantmentEffects {
    values: HashMap<String, Vec<LevelBasedAmount>>,
    /// `effects.minecraft:attributes`: the typed attribute entries whose
    /// `amount` may be a `minecraft:fraction` (`sweeping_edge.json`).
    attributes: Vec<EnchantmentAttributeEffectDef>,
    /// `effects.minecraft:post_attack` wind burst: the explosion payload the
    /// mace readers consume.
    wind_burst: Option<WindBurstEffect>,
}

/// One `minecraft:explode` `post_attack` entry of `wind_burst.json`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WindBurstEffect {
    /// `radius` — the explosion strength vanilla applies.
    radius: f64,
    /// `requirements.predicate.movement.fall_distance.min`, the fall distance
    /// the entry requires before it can fire.
    fall_distance_min: f64,
}

/// The `post_attack` component key. Only the wind-burst payload is read here;
/// the component's `enchanted`/`affected` sides are the attack predicate.
const ENCHANT_EFFECT_POST_ATTACK: &str = "minecraft:post_attack";

/// A loaded enchantment's parsed effects plus the body they were parsed from.
/// The equipment attribute layer is rebuilt every tick, so a definition is
/// parsed once and re-parsed exactly when the registry's body differs from the
/// one recorded here — a `/datapack reload` therefore cannot be answered by a
/// stale memo, and no reload hook is needed.
struct EnchantmentEffectMemo {
    body: String,
    slots: Vec<String>,
    effects: EnchantmentEffects,
}

/// Ceiling on the parsed-enchantment memo below. Every memo is keyed by the
/// registry id of an enchantment the enabled packs define, and a `/reload` that
/// renames its whole set re-parses under a fresh key set, so the ceiling is what
/// keeps a reload loop from accumulating bodies. Clearing costs one re-parse per
/// enchantment read afterwards — never a wrong answer, because the body
/// comparison below is what decides a re-parse.
const MAX_ENCHANTMENT_EFFECT_MEMOS: usize = 4096;

fn enchantment_effect_memos() -> &'static Mutex<HashMap<i64, EnchantmentEffectMemo>> {
    static MEMOS: OnceLock<Mutex<HashMap<i64, EnchantmentEffectMemo>>> = OnceLock::new();
    MEMOS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The memoized parse of the loaded enchantment `enchantment`'s `effects`
/// block; `None` when no enabled pack defines that enchantment, which is the
/// only case a reader falls back.
fn loaded_enchantment_effects(enchantment: i64) -> Option<EnchantmentEffects> {
    let name = enchant_name(enchantment)?;
    let mut memos = enchantment_effect_memos()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let registry = dynamic_registries()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entry = registry.enchantment.get(name)?;
    if !memos
        .get(&enchantment)
        .is_some_and(|memo| memo.body == entry.raw)
    {
        if memos.len() >= MAX_ENCHANTMENT_EFFECT_MEMOS {
            memos.clear();
        }
        memos.insert(
            enchantment,
            EnchantmentEffectMemo {
                body: entry.raw.clone(),
                slots: entry.slots.clone(),
                effects: parse_enchantment_effects(&entry.raw),
            },
        );
    }
    memos.get(&enchantment).map(|memo| memo.effects.clone())
}

/// Evaluate one `effects.<component>` of loaded enchantment `name` at `level`,
/// accumulating vanilla's `EnchantmentValueEffect` chain over `base`. `None`
/// means the enabled packs do not define the enchantment or that component, so
/// the caller decides what the missing fact means instead of reading a guess.
fn enchantment_effect_value(name: &str, component: &str, level: i64, base: f32) -> Option<f32> {
    let id = enchant_id(name)?;
    let effects = loaded_enchantment_effects(id)?;
    let entries = effects.values.get(component)?;
    let mut value = f64::from(base);
    for amount in entries {
        value += amount.at(level);
    }
    Some(value as f32)
}

/// One line the first time a live combat reader has to answer without a
/// mounted enchantment definition. The value it returns is the documented
/// 1.21.1 formula the pack spells, so a data-less install keeps working — but
/// the fallback is counted and printed instead of passing for datapack content.
fn note_enchantment_effect_fallback(name: &str, component: &str) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static FALLBACKS: AtomicU64 = AtomicU64::new(0);
    let count = FALLBACKS.fetch_add(1, Ordering::Relaxed) + 1;
    if count == 1 || crate::trace_env::env_flag!("ENCHANT_TRACE") {
        eprintln!(
            "megu-server: enchantment `{name}` has no mounted `{component}` effect; \
             using the pinned 1.21.1 formula — mount `datapacks/vanilla` for the \
             authoritative definition"
        );
    }
}

/// Vanilla `EnchantmentHelper.updateEnchantments` attribute half: every
/// attribute effect the loaded enchantment `enchantment` contributes to an item
/// worn in `slot` at `level`. All three facts are datapack content — the effect
/// list (`effects.minecraft:attributes`), the `slots` gate
/// (`Enchantment.matchingSlot`) and the amount (`LevelBasedValue`) — so an
/// enchantment no enabled pack defines contributes nothing instead of falling
/// back to a hand table.
fn enchantment_attribute_effects(
    enchantment: i64,
    level: i64,
    slot: ItemAttrSlotGroup,
) -> Vec<EnchantmentAttributeEffect> {
    if level <= 0 {
        return Vec::new();
    }
    let mut memos = enchantment_effect_memos()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    {
        let registry = dynamic_registries()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(name) = enchant_name(enchantment) else {
            return Vec::new();
        };
        let Some(entry) = registry.enchantment.get(name) else {
            return Vec::new();
        };
        if !memos
            .get(&enchantment)
            .is_some_and(|memo| memo.body == entry.raw)
        {
            memos.insert(
                enchantment,
                EnchantmentEffectMemo {
                    body: entry.raw.clone(),
                    slots: entry.slots.clone(),
                    effects: parse_enchantment_effects(&entry.raw),
                },
            );
        }
    }
    let Some(memo) = memos.get(&enchantment) else {
        return Vec::new();
    };
    if !memo
        .slots
        .iter()
        .filter_map(|group| ItemAttrSlotGroup::from_snbt(group))
        .any(|group| group.applies_to(slot))
    {
        return Vec::new();
    }
    memo.effects
        .attributes
        .iter()
        .map(|effect| EnchantmentAttributeEffect {
            attribute: effect.attribute.clone(),
            modifier: effect.modifier.clone(),
            amount: effect.amount.at(level),
            operation: effect.operation,
        })
        .collect()
}

/// Read one enchantment body's whole `effects` block: every value-effect
/// component (`minecraft:damage`, `minecraft:damage_protection`,
/// `minecraft:armor_effectiveness`,
/// `minecraft:smash_damage_per_fallen_block`, …), the typed attribute list and
/// the wind-burst payload `post_attack` carries.
fn parse_enchantment_effects(body: &str) -> EnchantmentEffects {
    let mut out = EnchantmentEffects {
        attributes: parse_enchantment_attribute_effects(body),
        ..EnchantmentEffects::default()
    };
    let Some(j) = jparse(body.as_bytes()) else {
        return out;
    };
    let Some(J::Obj(components)) = j.get("effects") else {
        return out;
    };
    for (component, list) in components {
        if component.as_str() == ENCHANT_EFFECT_ATTRIBUTES {
            continue;
        }
        if component.as_str() == ENCHANT_EFFECT_POST_ATTACK {
            out.wind_burst = parse_wind_burst_effect(list);
            continue;
        }
        let Some(entries) = list.as_arr() else {
            continue;
        };
        let mut amounts = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some(effect) = entry.get("effect") else {
                continue;
            };
            // Vanilla `EnchantmentValueEffect` types are `add`, `multiply`,
            // `remove` and `all_of`. Only `add` occurs in the 1.21.1 pack, and
            // it is the only one whose accumulate rule this reader carries: the
            // others drop their entry and say so rather than guess a rule.
            if effect.get("type").map(|t| t.str()) != Some("minecraft:add") {
                note_unsupported_enchant_value_effect(effect.get("type").map(J::str).unwrap_or(""));
                continue;
            }
            let Some(amount) = effect.get("value").and_then(LevelBasedAmount::parse) else {
                continue;
            };
            amounts.push(amount);
        }
        if !amounts.is_empty() {
            out.values.insert(component.clone(), amounts);
        }
    }
    out
}

/// The `minecraft:explode` payload of `effects.minecraft:post_attack`
/// (`wind_burst.json`): the explosion radius and the fall-distance the entry
/// requires. Entries whose `enchanted`/`affected` sides are not an attacker
/// explosion are not the wind burst and are skipped.
fn parse_wind_burst_effect(list: &J) -> Option<WindBurstEffect> {
    let entries = list.as_arr()?;
    for entry in entries {
        if entry.get("enchanted").map(|v| v.str()) != Some("attacker") {
            continue;
        }
        let Some(effect) = entry.get("effect") else {
            continue;
        };
        if effect.get("type").map(|v| v.str()) != Some("minecraft:explode") {
            continue;
        }
        let Some(radius) = effect.get("radius").map(J::num) else {
            continue;
        };
        let fall_distance_min = entry
            .get("requirements")
            .and_then(|requirements| requirements.get("predicate"))
            .and_then(|predicate| predicate.get("movement"))
            .and_then(|movement| movement.get("fall_distance"))
            .and_then(|distance| distance.get("min"))
            .map_or(0.0, J::num);
        return Some(WindBurstEffect {
            radius,
            fall_distance_min,
        });
    }
    None
}

/// One line the first time an `effects` value effect uses a type this reader
/// has no accumulate rule for.
fn note_unsupported_enchant_value_effect(effect_type: &str) {
    static SEEN: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if seen.iter().any(|seen| seen == effect_type) {
        return;
    }
    eprintln!(
        "megu-server: enchantment effect type `{effect_type}` has no accumulate rule here; \
         its entry contributes nothing"
    );
    seen.push(effect_type.to_owned());
}

/// Read the `effects.minecraft:attributes` list of one enchantment body.
fn parse_enchantment_attribute_effects(body: &str) -> Vec<EnchantmentAttributeEffectDef> {
    let Some(j) = jparse(body.as_bytes()) else {
        return Vec::new();
    };
    let Some(list) = j
        .get("effects")
        .and_then(|effects| effects.get(ENCHANT_EFFECT_ATTRIBUTES))
        .and_then(|attributes| attributes.as_arr())
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let (Some(attribute), Some(modifier)) = (
            entry.get("attribute").map(|v| v.str().to_owned()),
            entry.get("id").map(|v| v.str().to_owned()),
        ) else {
            continue;
        };
        let Some(operation) = entry
            .get("operation")
            .map(|v| v.str())
            .and_then(ItemAttrOp::from_snbt)
        else {
            continue;
        };
        let Some(amount) = entry.get("amount").and_then(LevelBasedAmount::parse) else {
            continue;
        };
        out.push(EnchantmentAttributeEffectDef {
            attribute,
            modifier,
            operation,
            amount,
        });
    }
    out
}

fn player_enchantments_conflict(a: i64, b: i64) -> bool {
    enchant_conflicts(a, b)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct EnchantmentOffer {
    required_level: i32,
    enchantments: Vec<(i64, i64)>,
    clue: Option<(i64, i64)>,
}

fn enchanting_offers(stack: &Stack, seed: i32, bookshelves: i32) -> [EnchantmentOffer; 3] {
    let item = item_to_name(stack.0).unwrap_or_default();
    let enchantability = if stack.1 == 1 && enchantments_get(&stack.2).is_empty() {
        item_enchantability(item)
    } else {
        0
    };
    let mut cost_rng = generation_math::Lcg::new(i64::from(seed) as u64);
    std::array::from_fn(|slot| {
        let mut required_level = enchantment_cost(&mut cost_rng, slot, bookshelves, enchantability);
        if required_level < slot as i32 + 1 {
            required_level = 0;
        }
        let mut rng = enchantment_slot_rng(seed, slot);
        let enchantments = if required_level > 0 {
            roll_table_enchantments(&mut rng, item, enchantability, required_level)
        } else {
            Vec::new()
        };
        let clue = if enchantments.is_empty() {
            None
        } else {
            Some(enchantments[rng.next_bound(enchantments.len() as i32) as usize])
        };
        EnchantmentOffer {
            required_level,
            enchantments,
            clue,
        }
    })
}

#[derive(Default)]
struct EnchantmentMenu {
    item: Stack,
    lapis: Stack,
    enchantment_seed: i32,
    offers: [EnchantmentOffer; 3],
}

#[derive(Debug, PartialEq, Eq)]
enum EnchantingClick {
    Rejected,
    Accepted,
    Enchanted,
}

impl EnchantmentMenu {
    fn refresh_offers(&mut self, seed: i32, bookshelves: i32) {
        self.enchantment_seed = seed;
        self.offers = enchanting_offers(&self.item, seed, bookshelves);
    }

    /// Handle a button against the offers last sent for the current slots.
    fn click_button(
        &mut self,
        button: i32,
        xp: &mut PlayerXpState,
        seed: &mut i32,
        creative: bool,
        player_rng: &mut generation_math::Lcg,
    ) -> EnchantingClick {
        let Ok(slot @ 0..=2) = usize::try_from(button) else {
            return EnchantingClick::Rejected;
        };
        let price = slot as u8 + 1;
        let offer = &self.offers[slot];
        if self.item.1 == 0 || self.item.0 == 0 || offer.required_level <= 0 {
            return EnchantingClick::Rejected;
        }
        let has_lapis = self.lapis.1 >= price && item_to_name(self.lapis.0) == Some("lapis_lazuli");
        if !creative
            && (!has_lapis || xp.level < offer.required_level || xp.level < i32::from(price))
        {
            return EnchantingClick::Rejected;
        }
        // Vanilla rolls the current item at the cost already shown by the menu.
        let item = item_to_name(self.item.0).unwrap_or_default();
        let mut rng = enchantment_slot_rng(self.enchantment_seed, slot);
        let rolled = roll_table_enchantments(
            &mut rng,
            item,
            item_enchantability(item),
            offer.required_level,
        );
        if rolled.is_empty() {
            return EnchantingClick::Accepted;
        }

        xp.give_experience_levels(-i32::from(price));
        *seed = player_rng.next_i32();
        if item == "book" {
            if let Some(book) = name_to_item("enchanted_book") {
                self.item.0 = book;
            }
        }
        let component = crafting_enchantment_component(&self.item);
        let mut applied = crafting_enchantments(&self.item);
        for (id, level) in rolled {
            if let Some((_, current)) = applied.iter_mut().find(|(existing, _)| *existing == id) {
                *current = (*current).max(level);
            } else {
                applied.push((id, level));
            }
        }
        let show = comp_get(&self.item.2, component).and_then(|data| data.last()) != Some(&0);
        comp_set(
            &mut self.item.2,
            component,
            enchantments_data(&applied, show),
        );
        if !creative {
            consume_menu_stack(&mut self.lapis, price);
        }
        self.enchantment_seed = *seed;
        self.offers = Default::default();
        EnchantingClick::Enchanted
    }
}

/// The property payload is window ID (u8), property (i16 BE), value (i16 BE).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowPropertyUpdate {
    pub property: i16,
    pub value: i16,
}

impl WindowPropertyUpdate {
    fn encode(self, window_id: u8) -> [u8; 5] {
        let property = self.property.to_be_bytes();
        let value = self.value.to_be_bytes();
        [window_id, property[0], property[1], value[0], value[1]]
    }
}

fn enchanting_window_properties(menu: &EnchantmentMenu) -> [WindowPropertyUpdate; 10] {
    let offers = &menu.offers;
    std::array::from_fn(|property| {
        let value = match property {
            0..=2 => offers[property].required_level as i16,
            3 => (menu.enchantment_seed & 0xffff) as i16,
            4..=6 => offers[property - 4].clue.map_or(-1, |(id, _)| id as i16),
            _ => offers[property - 7]
                .clue
                .map_or(-1, |(_, level)| level as i16),
        };
        WindowPropertyUpdate {
            property: property as i16,
            value,
        }
    })
}

fn enchantment_slot_rng(seed: i32, slot: usize) -> generation_math::Lcg {
    generation_math::Lcg::new(i64::from(seed.wrapping_add(slot as i32)) as u64)
}

fn roll_table_enchantments(
    rng: &mut generation_math::Lcg,
    item: &str,
    enchantability: i32,
    required_level: i32,
) -> Vec<(i64, i64)> {
    if enchantability <= 0 {
        return Vec::new();
    }
    let bonus_bound = enchantability / 4 + 1;
    let adjusted = required_level + 1 + rng.next_bound(bonus_bound) + rng.next_bound(bonus_bound);
    let spread = (rng.next_f32() + rng.next_f32() - 1.0) * 0.15;
    let adjusted = adjusted as f32;
    let mut power = (adjusted + adjusted * spread).round().max(1.0) as i32;
    let mut candidates = Vec::new();
    for rule in PLAYER_ENCHANTMENT_RULES {
        let resolved = resolved_enchantment_rule(rule);
        if !resolved_rule_in_table(rule, &resolved)
            || (item != "book" && !resolved_rule_accepts(&resolved, rule, item, true))
        {
            continue;
        }
        let Some(id) = enchant_id(rule.name) else {
            continue;
        };
        for level in (1..=resolved.max_level).rev() {
            let min = resolved.min_cost[0] + (level - 1) * resolved.min_cost[1];
            let max = resolved.max_cost[0] + (level - 1) * resolved.max_cost[1];
            if (min..=max).contains(&power) {
                candidates.push((id, i64::from(level), resolved.table_weight));
                break;
            }
        }
    }

    let mut selected = Vec::new();
    while !candidates.is_empty() {
        let mut draw = rng.next_bound(candidates.iter().map(|(_, _, weight)| *weight).sum());
        let Some(&(id, level, _)) = candidates.iter().find(|(_, _, weight)| {
            draw -= *weight;
            draw < 0
        }) else {
            break;
        };
        selected.push((id, level));
        if rng.next_bound(50) > power {
            break;
        }
        candidates
            .retain(|(other, _, _)| *other != id && !player_enchantments_conflict(id, *other));
        power /= 2;
    }
    if item == "book" && selected.len() > 1 {
        let index = rng.next_bound(selected.len() as i32) as usize;
        selected.remove(index);
    }
    selected
}

const COMP_PRIOR_WORK: i64 = 16;

fn prior_work_cost(repair_cost_nbt: i32) -> i32 {
    repair_cost_nbt
}

fn next_repair_cost(left_cost: i32, right_cost: i32) -> i32 {
    // `AnvilMenu.calculateIncreasedRepairCost`: `Math.min((long)cost * 2 + 1,
    // Integer.MAX_VALUE)` — the 64-bit multiply keeps a saturated prior-work
    // value from wrapping negative.
    i32::try_from(i64::from(left_cost.max(right_cost)) * 2 + 1).unwrap_or(i32::MAX)
}

fn anvil_max_damage(stack: &Stack) -> i64 {
    if comp_get(&stack.2, COMP_UNBREAKABLE).is_some() {
        return 0;
    }
    comp_varint(&stack.2, COMP_MAX_DAMAGE)
        .or_else(|| tool_max_damage(stack.0))
        .or_else(|| armor_max_damage(stack.0))
        .or_else(|| (item_to_name(stack.0) == Some("wolf_armor")).then_some(64))
        .unwrap_or(0)
        .clamp(0, i64::from(i32::MAX))
}

fn repair_material_in_tag(material: &str, tag: &str) -> bool {
    let bare = material.strip_prefix("minecraft:").unwrap_or(material);
    if let Some(item_id) = name_to_item(bare) {
        if item_in_tag_or_vanilla(item_id, bare, tag) {
            return true;
        }
        if vanilla_datapack_loaded() || !vanilla_item_tags().is_empty() {
            return false;
        }
    }
    match tag {
        "planks" => bare.ends_with("_planks"),
        "stone_tool_materials" => matches!(bare, "cobblestone" | "blackstone" | "cobbled_deepslate"),
        _ => false,
    }
}

fn is_anvil_repair_material(item: &str, material: &str) -> bool {
    if let Some((tier, _)) = tool_parts(item) {
        return match tier {
            "wooden" => repair_material_in_tag(material, "planks"),
            "stone" => repair_material_in_tag(material, "stone_tool_materials"),
            "iron" => material == "iron_ingot",
            "golden" => material == "gold_ingot",
            "diamond" => material == "diamond",
            "netherite" => material == "netherite_ingot",
            _ => false,
        };
    }
    if let Some((tier, _)) = armor_parts(item) {
        return match tier {
            "leather" => material == "leather",
            "chainmail" | "iron" => material == "iron_ingot",
            "golden" => material == "gold_ingot",
            "diamond" => material == "diamond",
            "netherite" => material == "netherite_ingot",
            "turtle" => material == "turtle_scute",
            _ => false,
        };
    }
    match item {
        "elytra" => material == "phantom_membrane",
        "shield" => repair_material_in_tag(material, "planks"),
        "mace" => material == "breeze_rod",
        "wolf_armor" => material == "armadillo_scute",
        _ => false,
    }
}

fn crafting_enchantment_component(stack: &Stack) -> i64 {
    if item_to_name(stack.0) == Some("enchanted_book") {
        COMP_STORED_ENCHANTMENTS
    } else {
        COMP_ENCHANTMENTS
    }
}

fn crafting_enchantments(stack: &Stack) -> Vec<(i64, i64)> {
    if crafting_enchantment_component(stack) == COMP_ENCHANTMENTS {
        return enchantments_get(&stack.2);
    }
    let Some(mut data) = comp_get(&stack.2, COMP_STORED_ENCHANTMENTS) else {
        return Vec::new();
    };
    let count = read_varint(&mut data).unwrap_or_default().min(64);
    (0..count)
        .map_while(|_| Some((read_varint(&mut data)?, read_varint(&mut data)?)))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct AnvilResult {
    stack: Stack,
    level_cost: i32,
    right_consumed: u8,
}

#[derive(Debug, PartialEq, Eq)]
enum AnvilError {
    InvalidInput,
    TooExpensive(i32),
}

fn merge_anvil_enchantments(
    output: &mut Stack,
    sacrifice: &Stack,
    item: &str,
    from_book: bool,
    creative: bool,
) -> Result<i64, AnvilError> {
    let mut enchantments = crafting_enchantments(output);
    let mut cost = 0;
    let mut accepted = false;
    let mut rejected = false;
    for (incoming, incoming_level) in crafting_enchantments(sacrifice) {
        let conflicts = enchantments
            .iter()
            .filter(|(existing, _)| player_enchantments_conflict(*existing, incoming))
            .count() as i64;
        cost += conflicts;
        let Some(rule) = PLAYER_ENCHANTMENT_RULES
            .iter()
            .find(|rule| enchant_id(rule.name) == Some(incoming))
        else {
            rejected = true;
            continue;
        };
        let resolved = resolved_enchantment_rule(rule);
        if conflicts > 0
            || !(creative
                || item == "enchanted_book"
                || resolved_rule_accepts(&resolved, rule, item, false))
        {
            rejected = true;
            continue;
        }
        let existing = enchantments.iter_mut().find(|(id, _)| *id == incoming);
        let previous = existing.as_ref().map_or(0, |entry| entry.1);
        let level = if previous == incoming_level {
            incoming_level.saturating_add(1)
        } else {
            previous.max(incoming_level)
        }
        .min(i64::from(resolved.max_level));

        if let Some(entry) = existing {
            entry.1 = level;
        } else {
            enchantments.push((incoming, level));
        }
        let weight = if from_book {
            (resolved.anvil_cost / 2).max(1)
        } else {
            resolved.anvil_cost
        };
        cost += i64::from(weight) * level;
        accepted = true;
    }
    if !accepted && rejected {
        return Err(AnvilError::InvalidInput);
    }
    if accepted {
        let component = crafting_enchantment_component(output);
        let show = comp_get(&output.2, component).and_then(|data| data.last()) != Some(&0);
        comp_set(
            &mut output.2,
            component,
            enchantments_data(&enchantments, show),
        );
        if output.1 > 1 {
            cost = 40;
        }
    }
    Ok(cost)
}

// StringUtil.isBlank treats only printable, non-space ASCII as nonblank.
fn anvil_name_is_blank(name: &str) -> bool {
    !name.bytes().any(|byte| byte.is_ascii_graphic())
}

// Pure combat, enchantment, mining, and item durability mechanics for Java
// Edition 1.21.1. These are kept independent from the server loop so callers
// can supply world- and entity-specific facts without making this module stateful.

#[derive(Clone, Copy, Debug, PartialEq)]
struct PlayerAabb {
    min: [f64; 3],
    max: [f64; 3],
}

impl PlayerAabb {
    fn inflate(self, horizontal: f64, vertical: f64) -> Self {
        Self {
            min: [
                self.min[0] - horizontal,
                self.min[1] - vertical,
                self.min[2] - horizontal,
            ],
            max: [
                self.max[0] + horizontal,
                self.max[1] + vertical,
                self.max[2] + horizontal,
            ],
        }
    }

    fn intersects(self, other: Self) -> bool {
        (0..3).all(|axis| self.max[axis] >= other.min[axis] && self.min[axis] <= other.max[axis])
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SweepAttack {
    eligible: bool,
    damage: f32,
    search_box: PlayerAabb,
}

/// The entity position a candidate AABB stands for. Vanilla builds a mob/player
/// box around `Entity.position()` as `(center x, min y, center z)`, which is
/// exactly how the sweep callers in `play_protocol_combat.rs` construct the box
/// they hand over, so the per-candidate distance is recoverable from the box
/// without a second parallel position argument.
fn aabb_entity_position(b: PlayerAabb) -> [f64; 3] {
    [
        (b.min[0] + b.max[0]) * 0.5,
        b.min[1],
        (b.min[2] + b.max[2]) * 0.5,
    ]
}

/// `Entity.distanceToSqr(Entity)`.
fn entity_distance_to_sqr(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum()
}

/// `Attributes.SWEEPING_DAMAGE_RATIO`, which `sweeping_edge.json` installs as a
/// `minecraft:fraction` attribute effect (`(level + 1) / (level + 2)`). The
/// loaded pack's own formula answers; the pinned formula is only the fallback
/// for a checkout that mounts no vanilla pack.
fn sweeping_damage_ratio(level: i32) -> f32 {
    if level <= 0 {
        return 0.0;
    }
    let parsed = enchant_id("sweeping_edge")
        .and_then(loaded_enchantment_effects)
        .and_then(|effects| {
            effects
                .attributes
                .iter()
                .find(|effect| effect.attribute == "minecraft:player.sweeping_damage_ratio")
                .map(|effect| effect.amount.at(i64::from(level)))
        });
    match parsed {
        Some(ratio) => ratio as f32,
        None => {
            note_enchantment_effect_fallback("sweeping_edge", ENCHANT_EFFECT_ATTRIBUTES);
            let level = level as f32;
            level / (level + 1.0)
        }
    }
}

fn sweeping_edge_damage(level: i32, base_attack_damage: f32) -> f32 {
    1.0 + sweeping_damage_ratio(level) * base_attack_damage
}

// Combat predicate keeps its individual native attack-state inputs.
#[allow(clippy::too_many_arguments)]
fn sweeping_attack(
    attack_strength: f32,
    on_ground: bool,
    sprinting: bool,
    critical: bool,
    attacker_position: [f64; 3],
    target_box: PlayerAabb,
    candidate_box: PlayerAabb,
    base_attack_damage: f32,
    sweeping_edge_level: i32,
) -> SweepAttack {
    let search_box = target_box.inflate(1.0, 0.25);
    // `Player.attack` tests `this.distanceToSqr(livingEntity) < 9.0` per
    // candidate: the 3.0-block reach is measured from the attacker to *that*
    // entity, not to the primary target, and the bound is strict.
    let candidate_position = aabb_entity_position(candidate_box);
    let eligible = attack_strength > 0.9
        && on_ground
        && !sprinting
        && !critical
        && entity_distance_to_sqr(attacker_position, candidate_position) < 9.0
        && sweeping_target_in_range(search_box, candidate_box);
    SweepAttack {
        eligible,
        damage: if eligible {
            sweeping_edge_damage(sweeping_edge_level, base_attack_damage)
        } else {
            0.0
        },
        search_box,
    }
}

fn sweeping_target_in_range(search_box: PlayerAabb, candidate_box: PlayerAabb) -> bool {
    search_box.intersects(candidate_box)
}

#[cfg(test)]
fn knockback_strength(base_strength: f32, knockback_level: i32) -> f32 {
    base_strength + knockback_level.max(0) as f32 * 0.5
}

fn unbreaking_consumes_durability(level: i32, random_0_to_1: f32, is_armor: bool) -> bool {
    let level = level.max(0) as f32;
    let damage_chance = if is_armor {
        0.6 + 0.4 / (level + 1.0)
    } else {
        1.0 / (level + 1.0)
    };
    random_0_to_1 >= 0.0 && random_0_to_1 < damage_chance
}

/// Vanilla `FishingHook` wait: the bite roll is `Mth.nextInt(random, 100, 600)`
/// and Lure subtracts `100 ticks * level` from it, floored so the bite window
/// never drops below 20 ticks. `base_wait_ticks` is therefore a value off that
/// 100..=600 roll, not the fixed `BOBBER_BITE_GT` tick count: measuring the
/// reduction from anything shorter collapses Lure I, II and III onto the floor.
fn lure_wait_ticks(base_wait_ticks: i32, level: i32) -> i32 {
    (base_wait_ticks - level.max(0).saturating_mul(100)).max(20)
}

/// The wait roll the port derives for one bobber: vanilla draws
/// `Mth.nextInt(random, 100, 600)`, and the engine has no per-bobber RNG, so the
/// eid stands in for the draw (`eid * 2654435761 % 501` spans the whole range).
fn fishing_wait_roll(eid: i32) -> i32 {
    100 + (eid.unsigned_abs().wrapping_mul(2654435761) % 501) as i32
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FishingLootWeights {
    treasure: i32,
    junk: i32,
    fish: i32,
}

/// The vanilla `gameplay/fishing` base split; `luck` is the Luck of the Sea
/// level (`quality +2` on treasure, `quality -2` on junk, fish unchanged).
fn luck_of_the_sea_weights(level: i32, base: FishingLootWeights) -> FishingLootWeights {
    let luck = level.max(0);
    FishingLootWeights {
        treasure: (base.treasure + 2 * luck).max(0),
        junk: (base.junk - 2 * luck).max(0),
        fish: base.fish.max(0),
    }
}

#[cfg(test)]
fn thorns_triggers(level: i32, random_0_to_1: f32) -> bool {
    let chance = (level.max(0) as f32 * 0.15).min(1.0);
    random_0_to_1 >= 0.0 && random_0_to_1 < chance
}

#[cfg(test)]
fn thorns_damage(level: i32, random_1_to_4: u32) -> u32 {
    if level <= 0 {
        0
    } else if level > 10 {
        level as u32
    } else {
        random_1_to_4.clamp(1, 4)
    }
}

#[cfg(test)]
fn respiration_air_ticks(level: i32) -> i32 {
    300_i32.saturating_mul(level.max(0).saturating_add(1))
}

#[cfg(test)]
fn respiration_preserves_air(level: i32, random_0_to_1: f32) -> bool {
    level > 0 && random_0_to_1 >= 0.0 && random_0_to_1 < level as f32 / (level as f32 + 1.0)
}

#[cfg(test)]
fn depth_strider_underwater_factor(level: i32) -> f32 {
    level.clamp(0, 3) as f32 / 3.0
}

#[cfg(test)]
fn soul_speed_multiplier(level: i32) -> f32 {
    1.0 + level.max(0) as f32 * 0.03
}

// 1.21.1 enchantment effects from Enchantments.bootstrap and the relevant
// item implementations. These evaluators take the world conditions explicitly.
#[cfg(all(test, megu_vanilla_data))]
fn soul_speed_on_soul_block_bonus(level: i32, standing_on_soul_block: bool) -> f32 {
    if !standing_on_soul_block || level <= 0 {
        return 0.0;
    }
    0.03 + level as f32 * 0.0105
}

fn frost_walker_freeze_radius(level: i32) -> i32 {
    if level <= 0 { 0 } else { level.saturating_add(2).min(16) }
}

#[cfg(all(test, megu_vanilla_data))]
fn respiration_air_loss_probability(level: i32) -> f32 {
    1.0 / (level.max(0) as f32 + 1.0)
}

#[cfg(all(test, megu_vanilla_data))]
fn aqua_affinity_mining_factor(level: i32, submerged: bool) -> f32 {
    if submerged && level <= 0 { 0.2 } else { 1.0 }
}

#[cfg(all(test, megu_vanilla_data))]
fn feather_falling_damage_reduction(level: i32) -> f32 {
    // Each level contributes three protection points; each point is four percent.
    (level.max(0) as f32 * 0.12).min(0.80)
}

#[cfg(all(test, megu_vanilla_data))]
fn quick_charge_crossbow_ticks(level: i32) -> i32 {
    // floor((1.25 - 0.25 * level) * 20) in CrossbowItem.getPullTime.
    25 - 5 * level.clamp(0, 3)
}

#[cfg(all(test, megu_vanilla_data))]
fn multishot_projectile_angles(level: i32) -> &'static [f32] {
    if level > 0 { &[-10.0, 0.0, 10.0] } else { &[0.0] }
}

#[cfg(all(test, megu_vanilla_data))]
fn piercing_max_entities(level: i32) -> i32 {
    level.max(0).saturating_add(1)
}

/// Vanilla `EnchantmentHelper.modifyFallBasedDamage`'s mace half:
/// `minecraft:smash_damage_per_fallen_block` per fallen block. The per-block
/// amount is the loaded pack's own `LevelBasedValue`
/// (`density.json`: `linear 0.5 / +0.5`), read here instead of re-deriving the
/// slope from the level.
fn density_smash_bonus_damage(level: i32, fall_blocks: f32) -> f32 {
    if level <= 0 || fall_blocks <= 0.0 {
        return 0.0;
    }
    let component = "minecraft:smash_damage_per_fallen_block";
    let per_block = enchantment_effect_value("density", component, i64::from(level), 0.0)
        .unwrap_or_else(|| {
            note_enchantment_effect_fallback("density", component);
            0.5 * level as f32
        });
    per_block * fall_blocks
}

/// Vanilla `EnchantmentHelper.modifyArmorEffectiveness`'s breach half: the
/// effectiveness fraction starts at `1.0` and
/// `minecraft:armor_effectiveness` accumulates onto it (`breach.json`:
/// `linear -0.15 / -0.15`) so the fraction stays floored at zero.
#[cfg(all(test, megu_vanilla_data))]
fn breach_effective_armor_fraction(level: i32) -> f32 {
    if level <= 0 {
        return 1.0;
    }
    let component = "minecraft:armor_effectiveness";
    enchantment_effect_value("breach", component, i64::from(level), 1.0)
        .unwrap_or_else(|| {
            note_enchantment_effect_fallback("breach", component);
            1.0 - 0.15 * level as f32
        })
        .max(0.0)
}

/// The wind burst explosion strength: `wind_burst.json`'s
/// `post_attack -> minecraft:explode` radius, gated on the same
/// `fall_distance.min` the entry's requirement carries.
fn wind_burst_bounce_strength(level: i32, smash_fall_blocks: f32, fall_flying: bool) -> f32 {
    if level <= 0 || fall_flying {
        return 0.0;
    }
    let burst = enchant_id("wind_burst")
        .and_then(loaded_enchantment_effects)
        .and_then(|effects| effects.wind_burst);
    let Some(burst) = burst else {
        note_enchantment_effect_fallback("wind_burst", ENCHANT_EFFECT_POST_ATTACK);
        // The 1.21.1 `wind_burst.json` payload: radius 3.5, fall distance 1.5.
        return if smash_fall_blocks > 1.5 {
            3.5 * level as f32
        } else {
            0.0
        };
    };
    if smash_fall_blocks <= burst.fall_distance_min as f32 {
        return 0.0;
    }
    // The resulting upward velocity also depends on the explosion geometry and
    // the affected entity's position; this is the strength vanilla applies.
    burst.radius as f32 * level as f32
}

#[cfg(all(test, megu_vanilla_data))]
fn riptide_dash_velocity(
    level: i32,
    wet: bool,
    use_ticks: i32,
    yaw_degrees: f32,
    pitch_degrees: f32,
) -> Option<[f32; 3]> {
    if level <= 0 || !wet || use_ticks < 10 {
        return None;
    }
    let strength = 0.75 * (level as f32 + 1.0);
    let yaw = yaw_degrees.to_radians();
    let pitch = pitch_degrees.to_radians();
    Some([
        -yaw.sin() * pitch.cos() * strength,
        -pitch.sin() * strength,
        yaw.cos() * pitch.cos() * strength,
    ])
}

#[cfg(all(test, megu_vanilla_data))]
fn channeling_strikes_lightning(
    level: i32,
    thunderstorm: bool,
    sky_visible: bool,
    trident_hit: bool,
    hit_entity: bool,
    hit_lightning_rod: bool,
) -> bool {
    level > 0 && thunderstorm && sky_visible && trident_hit && (hit_entity || hit_lightning_rod)
}

// ---------- live enchant consumers (movement / fishing tick hooks) ----------

// Vanilla's Swift Sneak movement half is *not* a consumer in this file: the
// enchantment is an attribute effect on `minecraft:player.sneaking_speed`
// (`effects.minecraft:attributes` -> `player.sneaking_speed`, `add_value`),
// so `enchantment_attribute_effects` above feeds the attribute layer owned by
// `combat_and_health::refresh_equip_attrs` and every reader goes through
// `attr_of("player.sneaking_speed")`. A local multiplier here would be a second
// parallel copy of the same datapack fact.

/// Vanilla `FrostWalkerEnchantment.onEntityMoved`: while the player stands
/// on solid ground, still (level 0) water sources within `min(16, 2 + level)`
/// of the feet — with air above — freeze into `frosted_ice` at age 0.
/// Returns the number of cells frozen this tick.
fn frost_walker_freeze(c: &Client) -> usize {
    let level = {
        let inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
        let held = *c.held.lock().unwrap_or_else(|e| e.into_inner());
        enchant_effect_inv_slots(14, held, &[8])
            .iter()
            .filter_map(|slot| inv.get(slot))
            .map(|stack| enchant_level(&stack.2, 14))
            .max()
            .unwrap_or(0)
    };
    let radius = frost_walker_freeze_radius(level as i32);
    if radius <= 0 {
        return 0;
    }
    let (x, y, z, _, _, grounded) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
    if !grounded {
        return 0;
    }
    let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
    let Some(reg) = crate::block_registry::breg() else {
        return 0;
    };
    let Some(frosted) = name_to_state("frosted_ice") else {
        return 0;
    };
    // `freezeNearby` scans `offset(-r,-1,-r)..offset(+r,+1,+r)` and keeps only
    // cells `closerToCenterThan(position, r)`.
    let feet = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let reach = f64::from(radius);
    let mut frozen = 0;
    for dx in -radius..=radius {
        for dy in -1..=1 {
            for dz in -radius..=radius {
                let (cx, cy, cz) = (feet.0 + dx, feet.1 + dy, feet.2 + dz);
                let dd = (cx as f64 + 0.5 - x).powi(2)
                    + (cy as f64 + 0.5 - y).powi(2)
                    + (cz as f64 + 0.5 - z).powi(2);
                if dd > reach * reach {
                    continue;
                }
                // The cell above must be air (`FrostWalkerEnchantment` only
                // ices the open surface); the candidate must be a still
                // water source (LiquidBlock.LEVEL == 0).
                if !reg.is_air(block_at_dim(dim, cx, cy + 1, cz)) {
                    continue;
                }
                let st = block_at_dim(dim, cx, cy, cz);
                if reg.name_of(st) != "minecraft:water"
                    || reg.get_prop(st, "level").as_deref() != Some("0")
                {
                    continue;
                }
                set_block_dim(dim, cx, cy, cz, frosted);
                note_block_update_dim(dim, cx, cy, cz, frosted);
                frozen += 1;
            }
        }
    }
    frozen
}

/// Owner eid -> the Luck of the Sea-adjusted catch weights for the bobber
/// currently in the water (`gameplay/fishing` pays treasure/junk/fish).
static FISHING_LUCK: OnceLock<Mutex<HashMap<i32, FishingLootWeights>>> = OnceLock::new();
fn fishing_luck() -> &'static Mutex<HashMap<i32, FishingLootWeights>> {
    FISHING_LUCK.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Bobber eids whose Lure wait reduction already landed on `Bobber.age`;
/// entries are pruned the moment the bobber leaves the store.
static FISHING_LURE_APPLIED: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
fn fishing_lure_applied() -> &'static Mutex<HashSet<i32>> {
    FISHING_LURE_APPLIED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The vanilla `gameplay/fishing` base weights: 5% treasure, 10% junk, fish
/// the remainder.
const FISHING_BASE_WEIGHTS: FishingLootWeights = FishingLootWeights {
    treasure: 5,
    junk: 10,
    fish: 85,
};

/// Per-player fishing enchant consumption on the movement tick. Lure (id 21)
/// pulls the bite threshold forward by `100 ticks * level` (floor 20 ticks)
/// off the bobber's own `100..=600` wait roll, once per cast; Luck of the Sea
/// (id 20) re-weights the catch table kept for the reel (`treasure +2`,
/// `junk -2` per level).
fn apply_fishing_enchants(c: &Client) {
    let (luck, lure) = {
        let inv = c.inv.lock().unwrap_or_else(|e| e.into_inner());
        let held = *c.held.lock().unwrap_or_else(|e| e.into_inner());
        let rod = name_to_item("fishing_rod").unwrap_or(931);
        [36 + held, 45]
            .iter()
            .filter_map(|slot| inv.get(slot))
            .find(|stack| stack.0 == rod)
            .map(|stack| (enchant_level(&stack.2, 20), enchant_level(&stack.2, 21)))
            .unwrap_or((0, 0))
    };
    let mut fb = bobbers().lock().unwrap_or_else(|e| e.into_inner());
    if !fb.iter().any(|b| b.owner == c.eid) {
        fishing_luck().lock().unwrap_or_else(|e| e.into_inner()).remove(&c.eid);
        fishing_lure_applied()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|eid| fb.iter().any(|b| b.eid == *eid));
        return;
    }
    fishing_luck().lock().unwrap_or_else(|e| e.into_inner()).insert(
        c.eid,
        luck_of_the_sea_weights(luck as i32, FISHING_BASE_WEIGHTS),
    );
    if lure <= 0 {
        return;
    }
    // `FishingHook`: `wait = Mth.nextInt(random, 100, 600)` then
    // `timeUntilLured -= 100 * lure`, floored at 20 ticks. The base is the
    // bobber's own roll (lifted to the port's `BOBBER_BITE_GT` settle window so
    // the enchant can never act before the bobber has settled), never a fixed
    // tick count — reducing from a fixed 75-tick wait floors every level at the
    // same 20 ticks.
    let settle = server_ticks(BOBBER_BITE_GT) as i32;
    let mut applied = fishing_lure_applied().lock().unwrap_or_else(|e| e.into_inner());
    for b in fb.iter_mut() {
        if b.owner != c.eid || applied.contains(&b.eid) {
            continue;
        }
        let wait = fishing_wait_roll(b.eid).max(settle);
        let shift = wait - lure_wait_ticks(wait, lure as i32);
        if shift > 0 {
            b.age += shift;
        }
        applied.insert(b.eid);
    }
    applied.retain(|eid| fb.iter().any(|b| b.eid == *eid));
}

/// Protocol 767 play clientbound packet 0x04 `award_stats` payload.
/// The network layer supplies the packet id and length framing.
fn encode_award_stats_0x04(entries: &[(u8, i32, i32)]) -> Vec<u8> {
    let mut payload = Vec::new();
    write_varint(&mut payload, entries.len() as i64);
    for &(category, stat_id, value) in entries {
        write_varint(&mut payload, category as i64);
        write_varint(&mut payload, stat_id as i64);
        write_varint(&mut payload, value as i64);
    }
    payload
}

// Vanilla 1.21.1's CUSTOM_STAT registry uses Stats.register insertion order.
// These are the raw ids sent under category 8 in ClientboundAwardStatsPacket.
#[cfg(all(test, megu_vanilla_data))]
fn v767_custom_stat_id(name: &str) -> Option<i32> {
    match name {
        "minecraft:play_time" => Some(1),
        "minecraft:time_since_rest" => Some(4),
        "minecraft:walk_one_cm" => Some(6),
        "minecraft:jump" => Some(21),
        "minecraft:damage_dealt" => Some(23),
        "minecraft:damage_taken" => Some(26),
        "minecraft:deaths" => Some(30),
        "minecraft:mob_kills" => Some(31),
        _ => None,
    }
}

// ---------- minecraft:tool facts ----------
// Vanilla reads a tool's mining behaviour from `DataComponents.TOOL` — the component every
// tool item carries as its default — through `Tool.getSpeed` / `Tool.isCorrectForDrops`.
// `assets/item_facts_1211.json` carries that component per item (`default_mining_speed`,
// `damage_per_block`, and the ordered rules), so the tier/kind string table is gone.
//
// A rule's selector is either an explicit block name or a `#tag`, and the tag resolves
// through the loaded 1.21.1 block registry (`BReg::in_tag`, whose membership comes from the
// mounted packs' `tags/block/**.json`). A pack that extends
// `#minecraft:mineable/pickaxe`, or a modded block inside it, therefore answers here with
// no code change; expanding the tag into a list would be a second copy of that fact.

/// The speed every item without a `minecraft:tool` component mines at: vanilla's bare hand.
const BARE_HAND_MINING_SPEED: f32 = 1.0;

/// Does one `minecraft:tool` rule selector select `block_state`? `#ns:tag` is a block tag
/// the loaded registry resolves; anything else is an explicit block name.
fn item_tool_rule_matches(selector: &str, block_state: u32, reg: &crate::block_registry::BReg) -> bool {
    match selector.strip_prefix('#') {
        Some(tag) => reg.in_tag(block_state, tag),
        None => reg.name_of(block_state) == selector,
    }
}

/// `Tool.getSpeed(state)`: the first rule in component order whose blocks select the state
/// and which carries a speed, else `Tool.defaultMiningSpeed`. `None` when the item carries
/// no `minecraft:tool` component or the block registry is not loaded, so a caller keeps its
/// own answer instead of reading a bare-hand 1.0 as this tool's speed.
fn tool_speed_for_block(item: &str, block_state: u32) -> Option<f32> {
    let spec = item_tool_spec(item)?;
    let reg = breg()?;
    for rule in &spec.rules {
        let Some(speed) = rule.speed else {
            continue;
        };
        if rule
            .blocks
            .iter()
            .any(|selector| item_tool_rule_matches(selector, block_state, reg))
        {
            return Some(speed);
        }
    }
    Some(spec.default_mining_speed)
}

/// `Tool.isCorrectForDrops(state)`: the first rule in component order whose blocks select
/// the state and which carries the flag, else `false` — a rule that carries no flag never
/// decides correctness. `None` when the item carries no `minecraft:tool` component or the
/// block registry is not loaded.
///
/// The live harvest caller is `menus_and_items::can_harvest`, which still asks the
/// registry-side tier table; switching it to this component answer is a one-line change in
/// that file, so the entry point is pinned the way this crate pins its loader seams rather
/// than left looking unused.
const _: fn(&str, u32) -> Option<bool> = tool_correct_for_drops;
fn tool_correct_for_drops(item: &str, block_state: u32) -> Option<bool> {
    let spec = item_tool_spec(item)?;
    let reg = breg()?;
    for rule in &spec.rules {
        let Some(correct) = rule.correct_for_drops else {
            continue;
        };
        if rule
            .blocks
            .iter()
            .any(|selector| item_tool_rule_matches(selector, block_state, reg))
        {
            return Some(correct);
        }
    }
    Some(false)
}

/// The held item's block-less mining speed, for the caller in `menus_and_items` that has not
/// carried the block through yet: the speed its tier rule carries, i.e. the rule whose
/// selector is a `#minecraft:mineable/<kind>` tag — the block class the tool is *for*.
///
/// A block-aware caller must use [`tool_speed_for_block`], which is the vanilla
/// `Tool.getSpeed(state)` walk. This projection exists for the legacy caller's shape: a tool
/// whose rules are all block-specific (a sword's `cobweb` / `#minecraft:sword_efficient`
/// rows) has no `mineable/` rule, so it answers `Tool.defaultMiningSpeed` — the same
/// bare-hand speed that caller already gates on. Do not grow a second tier table here; the
/// caller should carry its block state into [`tool_speed_for_block`] instead.
fn tool_base_mining_speed(item: &str) -> f32 {
    let Some(spec) = item_tool_spec(item) else {
        return BARE_HAND_MINING_SPEED;
    };
    spec.rules
        .iter()
        .find(|rule| {
            rule.speed.is_some()
                && rule
                    .blocks
                    .iter()
                    .any(|selector| selector.starts_with("#minecraft:mineable/"))
        })
        .and_then(|rule| rule.speed)
        .unwrap_or(spec.default_mining_speed)
}

fn mining_speed_after_modifiers(
    base_speed: f32,
    apply_efficiency: bool,
    efficiency_level: i32,
    dig_speed_amplifier: Option<i32>,
    mining_fatigue_amplifier: Option<i32>,
    in_water_without_aqua_affinity: bool,
    on_ground: bool,
) -> f32 {
    let mut speed = base_speed.max(0.0);
    if apply_efficiency && efficiency_level > 0 {
        let level = efficiency_level as f32;
        speed += level * level + 1.0;
    }
    if let Some(amplifier) = dig_speed_amplifier {
        speed *= 1.0 + 0.2 * (amplifier.max(0) as f32 + 1.0);
    }
    if let Some(amplifier) = mining_fatigue_amplifier {
        // `LivingEntity`'s switch table hardcodes each level; amplifier 2 is
        // 0.0027, not 0.3^3.
        const FATIGUE: [f32; 4] = [0.3, 0.09, 0.0027, 0.00081];
        speed *= FATIGUE[amplifier.clamp(0, 3) as usize];
    }
    if in_water_without_aqua_affinity {
        speed /= 5.0;
    }
    if !on_ground {
        speed /= 5.0;
    }
    speed
}

fn mining_speed_with_modifiers(
    base_speed: f32,
    effective_tool: bool,
    efficiency_level: i32,
    haste_amplifier: Option<i32>,
    mining_fatigue_amplifier: Option<i32>,
    in_water_without_aqua_affinity: bool,
    on_ground: bool,
) -> f32 {
    mining_speed_after_modifiers(
        base_speed,
        effective_tool,
        efficiency_level,
        haste_amplifier,
        mining_fatigue_amplifier,
        in_water_without_aqua_affinity,
        on_ground,
    )
}

/// `getDestroyProgress` for one tick — delegates to the canonical
/// `megu_core::break_progress` model the dig path and mod breakers share.
fn mining_damage_per_tick(speed: f32, block_hardness: f32, can_harvest: bool) -> f32 {
    megu_core::break_progress::destroy_progress_per_tick(speed, block_hardness, can_harvest)
}

/// Fully resolved block-breaking facts. Callers own registry lookups (the
/// held stack's base speed, the block hardness, and harvest permission); this
/// input owns the vanilla player modifiers so evaluation itself is pure.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MiningInputs {
    /// `ItemStack.getDestroySpeed` before Efficiency and status effects.
    base_speed: f32,
    /// Block destroy time (`hardness < 0` is unbreakable).
    hardness: f32,
    /// The registry/item-component harvest verdict for this exact pair.
    can_harvest: bool,
    efficiency_level: i32,
    haste_amplifier: Option<i32>,
    conduit_power_amplifier: Option<i32>,
    mining_fatigue_amplifier: Option<i32>,
    submerged_in_water: bool,
    has_aqua_affinity: bool,
    on_ground: bool,
}

impl Default for MiningInputs {
    fn default() -> Self {
        Self {
            base_speed: 1.0,
            hardness: 1.0,
            can_harvest: true,
            efficiency_level: 0,
            haste_amplifier: None,
            conduit_power_amplifier: None,
            mining_fatigue_amplifier: None,
            submerged_in_water: false,
            has_aqua_affinity: false,
            on_ground: true,
        }
    }
}

/// Everything a survival dig or prediction client needs to know about one
/// block/tool/effect combination, computed together from one input snapshot.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BreakProfile {
    /// Final destroy-speed multiplier after Efficiency, effects, water, and air.
    speed_multiplier: f32,
    can_harvest: bool,
    progress_per_tick: f32,
    instant_break: bool,
    expected_ticks: u32,
}

/// Evaluate the complete vanilla break profile in one pass over resolved facts.
/// The progress, instant-break, and tick-count terminals are all the canonical
/// `megu_core::break_progress` functions rather than local approximations.
fn evaluate_break_profile(inputs: &MiningInputs) -> BreakProfile {
    let speed_multiplier = mining_speed_after_modifiers(
        inputs.base_speed,
        inputs.base_speed > 1.0,
        inputs.efficiency_level,
        inputs.haste_amplifier.max(inputs.conduit_power_amplifier),
        inputs.mining_fatigue_amplifier,
        inputs.submerged_in_water && !inputs.has_aqua_affinity,
        inputs.on_ground,
    );

    let progress_per_tick =
        mining_damage_per_tick(speed_multiplier, inputs.hardness, inputs.can_harvest);
    BreakProfile {
        speed_multiplier,
        can_harvest: inputs.can_harvest,
        progress_per_tick,
        instant_break: megu_core::break_progress::instant_break(
            speed_multiplier,
            inputs.hardness,
            inputs.can_harvest,
        ),
        expected_ticks: megu_core::break_progress::ticks_to_break(
            inputs.hardness,
            inputs.can_harvest,
            speed_multiplier,
        ),
    }
}

/// `ServerPlayerGameMode`'s insta-break predicate — the same canonical
/// `f32` boundary check `megu_core::break_progress::instant_break` makes,
/// routed through the single-pass break-profile evaluator.
fn instant_mining_break(speed: f32, block_hardness: f32, can_harvest: bool) -> bool {
    evaluate_break_profile(&MiningInputs {
        base_speed: speed,
        hardness: block_hardness,
        can_harvest,
        ..MiningInputs::default()
    })
    .instant_break
}

/// Every input vanilla 1.21.1 `Player.getDestroySpeed` consults, pre-resolved
/// so the evaluator stays pure: the held item's `minecraft:tool` component
/// answers the base speed, then Efficiency, the dig-speed effect, Mining
/// Fatigue, the water penalty and the airborne penalty apply in that order.
#[derive(Clone, Copy, Debug, Default)]
struct MiningSpeedContext<'a> {
    /// Held item name, e.g. "diamond_pickaxe"; anything without a tool
    /// component (including ""/"air", the bare hand) mines at speed 1.
    held_item: &'a str,
    /// Block being mined, e.g. "cobweb".
    block: &'a str,
    efficiency_level: i32,
    /// Haste amplifier, `None` when the effect is absent.
    haste_amplifier: Option<i32>,
    /// Conduit Power amplifier, `None` when the effect is absent.
    conduit_power_amplifier: Option<i32>,
    /// Mining Fatigue amplifier, `None` when the effect is absent.
    mining_fatigue_amplifier: Option<i32>,
    /// `isEyeInFluid(FluidTags.WATER)`.
    submerged_in_water: bool,
    has_aqua_affinity: bool,
    /// `onGround()` - being airborne divides the speed by five.
    on_ground: bool,
}

/// The `minecraft:tool` component half of `ItemStack.getDestroySpeed`: the held
/// item's speed against `block`, through the same `Tool.getSpeed` walk production uses
/// (`tool_speed_for_block`). An item with no tool component, or a block name the palette
/// does not carry, mines at the bare-hand speed.
fn mining_tool_speed(item: &str, block: &str) -> f32 {
    name_to_state(block)
        .and_then(|state| tool_speed_for_block(item, state))
        .unwrap_or(BARE_HAND_MINING_SPEED)
}

/// Vanilla 1.21.1 `Player.getDestroySpeed` (`digSpeed` in yarn): the tool
/// component speed, Efficiency only when the tool already beats bare hands,
/// `MobEffectUtil.getDigSpeedAmplification` (the stronger of Haste and Conduit
/// Power), the Mining Fatigue switch table, the /5 water penalty without Aqua
/// Affinity, and the /5 airborne penalty.
fn vanilla_destroy_speed(ctx: &MiningSpeedContext) -> f32 {
    evaluate_break_profile(&MiningInputs {
        base_speed: mining_tool_speed(ctx.held_item, ctx.block),
        hardness: 1.0,
        can_harvest: true,
        efficiency_level: ctx.efficiency_level,
        haste_amplifier: ctx.haste_amplifier,
        conduit_power_amplifier: ctx.conduit_power_amplifier,
        mining_fatigue_amplifier: ctx.mining_fatigue_amplifier,
        submerged_in_water: ctx.submerged_in_water,
        has_aqua_affinity: ctx.has_aqua_affinity,
        on_ground: ctx.on_ground,
    })
    .speed_multiplier
}

/// How many ticks `getDestroyProgress` accumulation takes to break the block:
/// `damage_per_tick = speed / hardness / (can_harvest ? 30 : 100)` and the
/// block drops once the running sum reaches 1. `0` means instant (zero
/// hardness, or `damage_per_tick >= 1` on the first check); `u32::MAX` means
/// never - a negative hardness block like bedrock keeps returning zero
/// progress, and so does mining with no effective speed.
#[cfg(test)]
fn vanilla_mining_ticks(hardness: f32, can_harvest: bool, speed: f32) -> u32 {
    evaluate_break_profile(&MiningInputs {
        base_speed: speed,
        hardness,
        can_harvest,
        ..MiningInputs::default()
    })
    .expected_ticks
}

/// The block state's `mineable/<kind>` tag through the loaded 1.21.1 registry,
/// in `BReg::tool_kind_of`'s encoding (sword 0, shovel 1, pickaxe 2, axe 3, hoe 4);
/// -1 when the registry is not loaded or the block has no preferred tool.
#[cfg(all(test, megu_vanilla_data))]
fn preferred_mining_tool(state: u32) -> i8 {
    breg().map_or(-1, |reg| reg.tool_kind_of(state))
}

/// `max_damage` by item name; the canonical table is `max_durability_by_name`
/// in `item_registry.rs` so every caller shares one name-keyed source (#217:
/// crossbow is 465, golden armour is x7, not x15).
fn item_max_durability(item: &str) -> Option<u32> {
    max_durability_by_name(item).map(u32::from)
}

#[cfg(test)]
mod player_mechanisms_combat_mining_durability_tests {
    use super::*;

    fn box_at(x: f64, y: f64, z: f64) -> PlayerAabb {
        PlayerAabb {
            min: [x, y, z],
            max: [x + 1.0, y + 1.0, z + 1.0],
        }
    }

    #[test]
    fn sweeping_attack_checks_conditions_damage_distance_and_aabb() {
        let target = box_at(0.0, 0.0, 0.0);
        let candidate = box_at(1.5, 0.0, 0.0);
        // `Player#attack` sweeps only on `attackStrength > 0.9` — an exact 0.9
        // charge is not enough.
        let sweep = sweeping_attack(
            0.91,
            true,
            false,
            false,
            [0.0, 0.0, 0.5],
            target,
            candidate,
            8.0,
            3,
        );
        assert!(sweep.eligible);
        assert!((sweep.damage - 7.0).abs() < 0.0001);
        assert!(
            !sweeping_attack(
                0.9,
                true,
                false,
                false,
                [0.0, 0.0, 0.5],
                target,
                candidate,
                8.0,
                0
            )
            .eligible,
            "the 0.9 attack-strength boundary is exclusive"
        );
        assert_eq!(sweep.search_box, target.inflate(1.0, 0.25));
        assert!(sweeping_target_in_range(sweep.search_box, candidate));
        assert!(
            !sweeping_attack(
                0.89,
                true,
                false,
                false,
                [-2.0, 0.0, 0.5],
                target,
                candidate,
                8.0,
                0
            )
            .eligible
        );
        assert!(
            !sweeping_attack(
                1.0,
                true,
                true,
                false,
                [-2.0, 0.0, 0.5],
                target,
                candidate,
                8.0,
                0
            )
            .eligible
        );
        assert!(
            !sweeping_attack(
                1.0,
                false,
                false,
                false,
                [-2.0, 0.0, 0.5],
                target,
                candidate,
                8.0,
                0
            )
            .eligible
        );
        assert!(
            !sweeping_attack(
                1.0,
                true,
                false,
                true,
                [-2.0, 0.0, 0.5],
                target,
                candidate,
                8.0,
                0
            )
            .eligible
        );
        assert!(
            !sweeping_attack(
                1.0,
                true,
                false,
                false,
                [-4.0, 0.0, 0.5],
                target,
                candidate,
                8.0,
                0
            )
            .eligible
        );
        assert_eq!(sweeping_edge_damage(0, 8.0), 1.0);
        assert!((sweeping_edge_damage(1, 8.0) - 5.0).abs() < 0.0001);
    }

    #[test]
    fn remaining_enchantment_calculations_match_requested_scaling() {
        assert_eq!(knockback_strength(1.0, 2), 2.0);
        assert!(unbreaking_consumes_durability(2, 0.32, false));
        assert!(!unbreaking_consumes_durability(2, 0.34, false));
        assert!(unbreaking_consumes_durability(3, 0.69, true));
        assert!(!unbreaking_consumes_durability(3, 0.71, true));
        assert_eq!(lure_wait_ticks(600, 2), 400);
        assert_eq!(lure_wait_ticks(100, 2), 20);
        assert_eq!(
            luck_of_the_sea_weights(
                2,
                FishingLootWeights {
                    treasure: 5,
                    junk: 10,
                    fish: 85
                }
            ),
            FishingLootWeights {
                treasure: 9,
                junk: 6,
                fish: 85
            }
        );
        assert!(thorns_triggers(2, 0.29));
        assert!(!thorns_triggers(2, 0.30));
        assert_eq!(thorns_damage(3, 9), 4);
        assert_eq!(thorns_damage(11, 9), 11);
        assert_eq!(respiration_air_ticks(3), 1_200);
        assert!(respiration_preserves_air(2, 0.66));
        assert!(!respiration_preserves_air(2, 0.67));
        assert_eq!(depth_strider_underwater_factor(2), 2.0 / 3.0);
        assert_eq!(depth_strider_underwater_factor(9), 1.0);
        assert!((soul_speed_multiplier(3) - 1.09).abs() < 0.0001);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mining_speed_applies_tool_enchantments_effects_and_break_threshold() {
        // The tier speeds are each tool's own `#minecraft:mineable/<kind>` rule.
        assert_eq!(tool_base_mining_speed("wooden_pickaxe"), 2.0);
        assert_eq!(tool_base_mining_speed("stone_pickaxe"), 4.0);
        assert_eq!(tool_base_mining_speed("iron_pickaxe"), 6.0);
        assert_eq!(tool_base_mining_speed("diamond_pickaxe"), 8.0);
        assert_eq!(tool_base_mining_speed("netherite_pickaxe"), 9.0);
        assert_eq!(tool_base_mining_speed("golden_axe"), 12.0);
        // A sword has no `mineable/` rule (its speeds are the `cobweb` and
        // `#minecraft:sword_efficient` rows), so this block-less projection is the
        // component default — the block-aware `tool_speed_for_block` is what answers 15/1.5.
        assert_eq!(tool_base_mining_speed("diamond_sword"), 1.0);
        // Shears are the same shape, and a non-tool has no component at all.
        assert_eq!(tool_base_mining_speed("shears"), 1.0);
        assert_eq!(tool_base_mining_speed("apple"), 1.0);
        assert_eq!(
            mining_speed_with_modifiers(6.0, true, 2, None, None, false, true),
            11.0
        );
        assert_eq!(
            mining_speed_with_modifiers(6.0, false, 2, None, None, false, true),
            6.0
        );
        assert!(
            (mining_speed_with_modifiers(6.0, false, 0, Some(1), None, false, true) - 8.4).abs()
                < 0.0001
        );
        assert!(
            (mining_speed_with_modifiers(6.0, false, 0, None, Some(1), true, false) - 0.0216).abs()
                < 0.0001
        );
        assert!(
            (mining_speed_with_modifiers(6.0, false, 0, None, Some(3), false, true) - 0.00486)
                .abs()
                < 0.00001
        );
        assert!(instant_mining_break(30.0, 1.0, true));
        assert!(!instant_mining_break(29.9, 1.0, true));
        assert!(instant_mining_break(0.0, 0.0, true));
        // The can_harvest divisor is the same formula megu_core owns: the
        // wrong-tool /100 path must not read as instant.
        assert!(!instant_mining_break(30.0, 1.0, false));
        assert!((mining_damage_per_tick(6.0, 2.0, true) - 0.1).abs() < 0.0001);
        assert!((mining_damage_per_tick(6.0, 2.0, false) - 0.03).abs() < 0.0001);
    }

    #[test]
    fn durability_lookup_covers_every_damageable_item_family() {
        if !item_facts_test_ready() {
            return;
        }
        for tier_and_expected in [
            ("wooden", 59),
            ("stone", 131),
            ("iron", 250),
            ("golden", 32),
            ("diamond", 1_561),
            ("netherite", 2_031),
        ] {
            for kind in ["sword", "pickaxe", "axe", "shovel", "hoe"] {
                assert_eq!(
                    item_max_durability(&format!("{}_{}", tier_and_expected.0, kind)),
                    Some(tier_and_expected.1)
                );
            }
        }
        assert_eq!(item_max_durability("leather_helmet"), Some(55));
        assert_eq!(item_max_durability("iron_chestplate"), Some(240));
        assert_eq!(item_max_durability("diamond_leggings"), Some(495));
        assert_eq!(item_max_durability("netherite_boots"), Some(481));
        assert_eq!(item_max_durability("turtle_helmet"), Some(275));
        for (item, durability) in [
            ("bow", 384),
            ("crossbow", 465),
            ("trident", 250),
            ("elytra", 432),
            ("shield", 336),
            ("flint_and_steel", 64),
            ("shears", 238),
            ("brush", 64),
            ("mace", 500),
            ("wolf_armor", 64),
            ("fishing_rod", 64),
            ("carrot_on_a_stick", 25),
            ("warped_fungus_on_a_stick", 100),
        ] {
            assert_eq!(item_max_durability(item), Some(durability), "{item}");
        }
        assert_eq!(item_max_durability("stone"), None);
    }
    fn enchanted_item(item: &str, ench: &[(i64, i64)]) -> Stack {
        let mut comps = Vec::new();
        comp_set(&mut comps, COMP_ENCHANTMENTS, enchantments_data(ench, true));
        (name_to_item(item).unwrap(), 1, comps)
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn swift_sneak_leggings_feed_the_sneaking_speed_attribute() {
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false)
            .expect("vanilla loads");
        let _guard = crate::world_guard();
        let (client, _rx) = crate::effect_tests::client_pair();
        let key = format!("p:{}", client.name);
        // Start from an empty equipment layer, whatever a previous test left.
        refresh_equip_attrs(&client);
        lk(synced_equip_attrs()).remove(&client.eid);
        assert_eq!(
            attr_of(&key, "player.sneaking_speed"),
            0.3,
            "no Swift Sneak keeps the vanilla 0.3 crawl"
        );
        // The effect itself is datapack content: Swift Sneak's
        // `effects.minecraft:attributes` entry, not a formula in this file.
        let swift_sneak = enchant_id("swift_sneak").expect("swift_sneak");
        let effects = enchantment_attribute_effects(swift_sneak, 3, ItemAttrSlotGroup::Legs);
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert_eq!(effects[0].attribute, "minecraft:player.sneaking_speed");
        assert_eq!(effects[0].modifier, "minecraft:enchantment.swift_sneak");
        assert_eq!(effects[0].operation, ItemAttrOp::AddValue);
        assert!(
            (effects[0].amount - 0.45).abs() < 1e-9,
            "{}",
            effects[0].amount
        );
        // A legs-only enchantment worn anywhere else contributes nothing.
        assert!(enchantment_attribute_effects(swift_sneak, 3, ItemAttrSlotGroup::Head).is_empty());
        for (level, want) in [(1, 0.45), (2, 0.60), (3, 0.75)] {
            client
                .inv
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(7, enchanted_item("iron_leggings", &[(swift_sneak, level)]));
            // The production hook refreshes the equipment attribute layer.
            refresh_equip_attrs(&client);
            let got = attr_of(&key, "player.sneaking_speed");
            assert!(
                (got - want).abs() < 1e-6,
                "Swift Sneak {level} must give {want}, got {got}"
            );
        }
        // The attribute's own registry range caps it at 1.0 no matter how high
        // the level is (level 5 is 0.3 + 0.75 = 1.05 before the clamp).
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(7, enchanted_item("iron_leggings", &[(swift_sneak, 5)]));
        refresh_equip_attrs(&client);
        assert_eq!(attr_of(&key, "player.sneaking_speed"), 1.0);
        // Taking the leggings off restores the base sneak speed.
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&7);
        refresh_equip_attrs(&client);
        assert_eq!(attr_of(&key, "player.sneaking_speed"), 0.3);
        // Swift Sneak changes movement speed only. Vanilla's exhaustion
        // hook still multiplies crouched ground movement by zero.
        *client.sneaking.lock().unwrap_or_else(|e| e.into_inner()) = true;
        let ex = player_movement_exhaustion(&client, (1.0, 70.0, 0.0));
        assert_eq!(ex, 0.0, "enchanted crouching charges no exhaustion");
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&7);
        let ex = player_movement_exhaustion(&client, (2.0, 70.0, 0.0));
        assert_eq!(ex, 0.0, "bare crouching charges no exhaustion");
    }

    #[test]
    fn fishing_enchants_shift_the_bite_off_the_wait_roll_and_reweight_the_catch() {
        let _guard = crate::world_guard();
        let (client, _rx) = crate::effect_tests::client_pair();
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(36, enchanted_item("fishing_rod", &[(20, 2), (21, 2)]));
        bobbers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|b| b.eid != 99905);
        fishing_lure_applied()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&99905);
        bobbers().lock().unwrap_or_else(|e| e.into_inner()).push(Bobber {
            eid: 99905,
            owner: 4242,
            x: 1.0,
            y: 63.0,
            z: 1.0,
            dx: 0.0,
            dy: 0.0,
            dz: 0.0,
            age: 0,
            bit: false,
            dip: 0,
            open_water: true,
            out_of_water_time: 0,
        });
        // Live wiring through the movement tick: Lure II shifts the wait
        // forward by `100 * 2` ticks measured from *this bobber's* vanilla
        // 100..=600 roll, and Luck of the Sea II re-weights to treasure 9 /
        // junk 6 / fish 85.
        player_movement_exhaustion(&client, (0.0, 70.0, 0.0));
        let wait = fishing_wait_roll(99905).max(server_ticks(BOBBER_BITE_GT) as i32);
        let shift = wait - lure_wait_ticks(wait, 2);
        assert_eq!(wait, 377, "the eid stands in for the 100..=600 wait roll");
        assert_eq!(shift, 200, "lure II subtracts 100 ticks per level");
        let fixture_age = || {
            bobbers()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .find(|b| b.eid == 99905)
                .map(|b| b.age)
        };
        assert_eq!(
            fixture_age(),
            Some(shift),
            "lure II shifts the bobber age by its 100*level reduction"
        );
        assert_eq!(
            fishing_luck()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&4242)
                .copied(),
            Some(FishingLootWeights {
                treasure: 9,
                junk: 6,
                fish: 85,
            }),
            "luck of the sea II adjusts the catch split"
        );
        // The shift lands once per cast — a second tick does not re-apply it.
        player_movement_exhaustion(&client, (0.0, 70.0, 0.0));
        assert_eq!(fixture_age(), Some(shift));
        // With the bobber gone the catch weights drop out of the map.
        bobbers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|b| b.eid != 99905);
        apply_fishing_enchants(&client);
        assert!(fishing_luck()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&4242)
            .is_none());
        assert!(!fishing_lure_applied()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&99905));
    }

    #[test]
    fn fishing_enchant_formulas_match_the_vanilla_table() {
        // Lure: -100 ticks per level off the vanilla 100..=600 wait roll, floor
        // 20 (`FishingHook` wait minus `getFishingTimeReduction`). Every level
        // must move the bite: measuring the reduction from a fixed 75-tick
        // count collapsed Lure I, II and III onto the same 20-tick bite.
        assert_eq!(lure_wait_ticks(100, 0), 100);
        assert_eq!(lure_wait_ticks(100, 1), 20);
        assert_eq!(lure_wait_ticks(600, 1), 500);
        assert_eq!(lure_wait_ticks(600, 2), 400);
        assert_eq!(lure_wait_ticks(600, 3), 300);
        assert_eq!(lure_wait_ticks(600, 10), 20);
        assert_eq!(lure_wait_ticks(119, 1), 20);
        let long_bite = [1, 2, 3].map(|level| lure_wait_ticks(600, level));
        assert!(
            long_bite[0] > long_bite[1] && long_bite[1] > long_bite[2],
            "Lure levels must stay distinct on a full-length roll: {long_bite:?}"
        );
        // Luck of the Sea: treasure +2, junk -2 per level on the 5/10/85 base.
        assert_eq!(
            luck_of_the_sea_weights(0, FISHING_BASE_WEIGHTS),
            FISHING_BASE_WEIGHTS
        );
        assert_eq!(
            luck_of_the_sea_weights(3, FISHING_BASE_WEIGHTS),
            FishingLootWeights {
                treasure: 11,
                junk: 4,
                fish: 85,
            }
        );
        // Junk never goes negative at high luck.
        assert_eq!(
            luck_of_the_sea_weights(9, FISHING_BASE_WEIGHTS).junk,
            0
        );
    }

}

/// Preview a repair. A nonblank rename sets a custom name, and a blank rename clears it.
#[cfg(test)]
fn anvil_result(
    left: &Stack,
    right: Option<&Stack>,
    rename: Option<&str>,
    creative: bool,
) -> Result<AnvilResult, AnvilError> {
    anvil_result_with_cost(left, right, rename, creative).1
}

/// [`anvil_result`] plus the cost the anvil window has to report.
///
/// `AnvilMenu#createResult` computes the cost before it decides whether the
/// interaction is allowed, and a refusal at `cost >= 40` (survival only) leaves
/// the output slot empty while the cost stays on the window property — that is
/// what makes the client draw "Too Expensive!". Callers that only need the
/// result use [`anvil_result`]; a menu that reports the property should read the
/// cost from here so a refused repair still shows its price instead of 0.
fn anvil_result_with_cost(
    left: &Stack,
    right: Option<&Stack>,
    rename: Option<&str>,
    creative: bool,
) -> (i32, Result<AnvilResult, AnvilError>) {
    let item = item_to_name(left.0)
        .filter(|&item| left.1 > 0 && item != "air")
        .ok_or(AnvilError::InvalidInput);
    let Ok(item) = item else {
        return (0, Err(AnvilError::InvalidInput));
    };
    // `createResult` opens with `left.isEmpty() || !canStoreEnchantments(left)`
    // and refuses everything, so the emptiness test above is the whole guard:
    // `canStoreEnchantments` is `left.has(enchanted_book ? STORED_ENCHANTMENTS :
    // ENCHANTMENTS)`, and both component types are always present on a non-empty
    // stack — `enchantments = EMPTY` sits in `DataComponents`' shared item
    // component map and the enchanted-book prototype carries
    // `stored_enchantments = EMPTY`. An already-enchanted book therefore passes,
    // just like every ordinary item; a sparse component model must not read "no
    // patch" as "cannot store enchantments", which would refuse to rename or
    // re-merge anything in the left slot.
    let mut output = left.clone();
    let left_work = comp_varint(&left.2, COMP_PRIOR_WORK).unwrap_or_default() as i32;
    let mut right_work = 0;
    let mut operation_cost = 0;
    let mut right_consumed = 0;

    if let Some(right) = right.filter(|stack| stack.1 > 0 && item_to_name(stack.0) != Some("air")) {
        right_work = comp_varint(&right.2, COMP_PRIOR_WORK).unwrap_or_default() as i32;
        let max_damage = anvil_max_damage(left);
        let damage = comp_varint(&left.2, COMP_DAMAGE)
            .unwrap_or_default()
            .clamp(0, max_damage);
        let material = item_to_name(right.0).unwrap_or_default();
        if max_damage > 0 && is_anvil_repair_material(item, material) {
            let unit = max_damage / 4;
            if damage == 0 || unit == 0 {
                return (0, Err(AnvilError::InvalidInput));
            }
            let units = ((damage + unit - 1) / unit).min(i64::from(right.1));
            comp_set_varint(&mut output.2, COMP_DAMAGE, (damage - units * unit).max(0));
            operation_cost += units;
            right_consumed = units as u8;
        } else {
            let from_book = material == "enchanted_book"
                || comp_get(&right.2, COMP_STORED_ENCHANTMENTS).is_some();
            if !from_book && (left.0 != right.0 || max_damage == 0) {
                return (0, Err(AnvilError::InvalidInput));
            }
            if !from_book {
                let right_max = anvil_max_damage(right);
                let right_damage = comp_varint(&right.2, COMP_DAMAGE)
                    .unwrap_or_default()
                    .clamp(0, right_max);
                let remaining =
                    max_damage - damage + right_max - right_damage + max_damage * 12 / 100;
                let combined_damage = (max_damage - remaining).max(0);
                if combined_damage < damage {
                    comp_set_varint(&mut output.2, COMP_DAMAGE, combined_damage);
                    operation_cost += 2;
                }
            }
            match merge_anvil_enchantments(&mut output, right, item, from_book, creative) {
                Ok(cost) => operation_cost += cost,
                Err(error) => return (0, Err(error)),
            }
            right_consumed = right.1;
        }
        // `AnvilMenu.createResult` (`cpw.m()`, bc 715-725):
        // `if (itemstack.getCount() > 1) { i = 40; }` forces "Too Expensive!"
        // in survival when enchanting or combining a stacked left-slot item,
        // while creative and pure stack renames remain allowed.
        if left.1 > 1 && operation_cost > 0 {
            operation_cost = 40;
        }
    }

    let mut rename_cost = 0;
    if let Some(name) = rename {
        let new_name = (!anvil_name_is_blank(name)).then(|| nbt_string(name));
        if comp_get(&output.2, COMP_CUSTOM_NAME) != new_name.as_deref() {
            rename_cost = 1;
            if let Some(name) = new_name {
                comp_set(&mut output.2, COMP_CUSTOM_NAME, name);
            } else {
                output
                    .2
                    .retain(|(component, _)| *component != COMP_CUSTOM_NAME);
            }
        }
    }
    let prior = i64::from(prior_work_cost(left_work)) + i64::from(prior_work_cost(right_work));
    let mut level_cost =
        (prior + operation_cost + rename_cost).clamp(0, i64::from(i32::MAX)) as i32;
    if operation_cost + rename_cost == 0 {
        // `createResult` writes the clamped `prior + operation` sum to the
        // window property *before* `if (i <= 0) result = EMPTY` empties the
        // output, so a preview with nothing to do still reports the prior-work
        // sum it would have charged instead of zero.
        return (level_cost, Err(AnvilError::InvalidInput));
    }
    if operation_cost == 0 {
        level_cost = level_cost.min(39);
    } else if level_cost >= 40 && !creative {
        // A refused repair still reports its price: the window property keeps
        // `level_cost` while the output slot stays empty.
        return (level_cost, Err(AnvilError::TooExpensive(level_cost)));
    }
    let repair_cost = if operation_cost == 0 {
        left_work.max(right_work)
    } else {
        next_repair_cost(left_work, right_work)
    };
    if repair_cost != 0 {
        comp_set_varint(&mut output.2, COMP_PRIOR_WORK, i64::from(repair_cost));
    } else {
        // A zero repair cost belongs to the default component map.
        output
            .2
            .retain(|(component, _)| *component != COMP_PRIOR_WORK);
    }
    (
        level_cost,
        Ok(AnvilResult {
            stack: output,
            level_cost,
            right_consumed,
        }),
    )
}

#[derive(Default)]
struct AnvilMenu {
    left: Stack,
    right: Stack,
    rename: Option<String>,
}

impl AnvilMenu {
    fn rename(&mut self, text: &str) -> bool {
        let filtered: String = text
            .chars()
            .filter(|&ch| ch >= ' ' && ch != '\u{7f}' && ch != '§')
            .collect();
        if filtered.encode_utf16().count() > 50 || self.rename.as_ref() == Some(&filtered) {
            return false;
        }
        self.rename = Some(filtered);
        true
    }

    /// `left_name` is the plain hover name of the left input, including custom
    /// styles flattened to text or the server's translation of its item name.
    fn result(&self, left_name: &str, creative: bool) -> Result<AnvilResult, AnvilError> {
        self.result_with_cost(left_name, creative).1
    }

    /// `AnvilMenu#createResult` as the menu reports it: the window cost (which
    /// survives a `>= 40` refusal so the client can render "Too Expensive!")
    /// together with the resolved result for the output slot.
    fn result_with_cost(&self, left_name: &str, creative: bool) -> (i32, Result<AnvilResult, AnvilError>) {
        let text = self.rename.as_deref().unwrap_or_default();
        let rename = (anvil_name_is_blank(text) || text != left_name).then_some(text);
        anvil_result_with_cost(&self.left, Some(&self.right), rename, creative)
    }

    /// The destination preflight must cover the entire result. The wear callback
    /// supplies a player RNG sample in [0, 1) if the block is still an anvil.
    fn take_result(
        &mut self,
        left_name: &str,
        xp: &mut PlayerXpState,
        creative: bool,
        can_receive: impl FnOnce(&Stack) -> bool,
        anvil_damage_roll: impl FnOnce() -> Option<f32>,
    ) -> Option<AnvilTakeResult> {
        let result = self.result(left_name, creative).ok()?;
        if result.level_cost <= 0
            || (!creative && xp.level < result.level_cost)
            || !can_receive(&result.stack)
        {
            return None;
        }
        let mut damage_anvil = false;
        if !creative {
            if let Some(roll) = anvil_damage_roll() {
                if !(0.0..1.0).contains(&roll) {
                    return None;
                }
                damage_anvil = roll < 0.12;
            }
            xp.give_experience_levels(-result.level_cost);
        }
        self.left = Stack::default();
        consume_menu_stack(&mut self.right, result.right_consumed);
        Some(AnvilTakeResult {
            output: result.stack,
            damage_anvil,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct AnvilTakeResult {
    output: Stack,
    damage_anvil: bool,
}

fn anvil_window_properties(repair_cost: i32) -> [WindowPropertyUpdate; 1] {
    [WindowPropertyUpdate {
        property: 0,
        value: repair_cost as i16,
    }]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PotionKind {
    Water,
    Mundane,
    Thick,
    Awkward,
    NightVision,
    LongNightVision,
    Invisibility,
    LongInvisibility,
    Leaping,
    LongLeaping,
    StrongLeaping,
    FireResistance,
    LongFireResistance,
    Swiftness,
    LongSwiftness,
    StrongSwiftness,
    Slowness,
    LongSlowness,
    StrongSlowness,
    TurtleMaster,
    LongTurtleMaster,
    StrongTurtleMaster,
    WaterBreathing,
    LongWaterBreathing,
    Healing,
    StrongHealing,
    Harming,
    StrongHarming,
    Poison,
    LongPoison,
    StrongPoison,
    Regeneration,
    LongRegeneration,
    StrongRegeneration,
    Strength,
    LongStrength,
    StrongStrength,
    Weakness,
    LongWeakness,
    Luck,
    SlowFalling,
    LongSlowFalling,
    WindCharged,
    Oozing,
    Infested,
    Weaving,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PotionForm {
    Drinkable,
    Splash,
    Lingering,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BrewingPotion {
    kind: PotionKind,
    form: PotionForm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrewingIngredient {
    NetherWart,
    FermentedSpiderEye,
    GoldenCarrot,
    RabbitFoot,
    MagmaCream,
    Sugar,
    TurtleHelmet,
    Pufferfish,
    GlisteringMelonSlice,
    SpiderEye,
    GhastTear,
    BlazePowder,
    PhantomMembrane,
    BreezeRod,
    SlimeBlock,
    Stone,
    Cobweb,
    Redstone,
    GlowstoneDust,
    Gunpowder,
    DragonBreath,
    GlassBottle,
}

impl BrewingIngredient {
    // PotionBrewing bootstraps these mixes in code in 1.21.1. GlassBottle
    // represents the dragon-breath remainder and cannot be placed here.
    fn from_item(name: &str) -> Option<Self> {
        Some(match name {
            "nether_wart" => Self::NetherWart,
            "fermented_spider_eye" => Self::FermentedSpiderEye,
            "golden_carrot" => Self::GoldenCarrot,
            "rabbit_foot" => Self::RabbitFoot,
            "magma_cream" => Self::MagmaCream,
            "sugar" => Self::Sugar,
            "turtle_helmet" => Self::TurtleHelmet,
            "pufferfish" => Self::Pufferfish,
            "glistering_melon_slice" => Self::GlisteringMelonSlice,
            "spider_eye" => Self::SpiderEye,
            "ghast_tear" => Self::GhastTear,
            "blaze_powder" => Self::BlazePowder,
            "phantom_membrane" => Self::PhantomMembrane,
            "breeze_rod" => Self::BreezeRod,
            "slime_block" => Self::SlimeBlock,
            "stone" => Self::Stone,
            "cobweb" => Self::Cobweb,
            "redstone" => Self::Redstone,
            "glowstone_dust" => Self::GlowstoneDust,
            "gunpowder" => Self::Gunpowder,
            "dragon_breath" => Self::DragonBreath,
            _ => return None,
        })
    }
}

fn brew_potion(potion: BrewingPotion, ingredient: BrewingIngredient) -> Option<BrewingPotion> {
    use BrewingIngredient::*;
    use PotionKind::*;

    let form = match (potion.form, ingredient) {
        (PotionForm::Drinkable, Gunpowder) => Some(PotionForm::Splash),
        (PotionForm::Splash, DragonBreath) => Some(PotionForm::Lingering),
        _ => None,
    };
    if let Some(form) = form {
        return Some(BrewingPotion { form, ..potion });
    }

    let kind = match (potion.kind, ingredient) {
        (Water, NetherWart) => Awkward,
        (Water, GlowstoneDust) => Thick,
        (
            Water,
            Redstone | BreezeRod | SlimeBlock | Stone | Cobweb | MagmaCream | RabbitFoot | Sugar
            | GlisteringMelonSlice | SpiderEye | GhastTear | BlazePowder,
        ) => Mundane,
        (Awkward, GoldenCarrot) => NightVision,
        (Awkward, MagmaCream) => FireResistance,
        (Awkward, RabbitFoot) => Leaping,
        (Awkward, TurtleHelmet) => TurtleMaster,
        (Awkward, Sugar) => Swiftness,
        (Awkward, Pufferfish) => WaterBreathing,
        (Awkward, GlisteringMelonSlice) => Healing,
        (Awkward, SpiderEye) => Poison,
        (Awkward, GhastTear) => Regeneration,
        (Awkward, BlazePowder) => Strength,
        (Awkward, PhantomMembrane) => SlowFalling,
        (Awkward, BreezeRod) => WindCharged,
        (Awkward, SlimeBlock) => Oozing,
        (Awkward, Stone) => Infested,
        (Awkward, Cobweb) => Weaving,
        (NightVision, Redstone) => LongNightVision,
        (Invisibility, Redstone) => LongInvisibility,
        (FireResistance, Redstone) => LongFireResistance,
        (Leaping, Redstone) => LongLeaping,
        (Slowness, Redstone) => LongSlowness,
        (TurtleMaster, Redstone) => LongTurtleMaster,
        (Swiftness, Redstone) => LongSwiftness,
        (WaterBreathing, Redstone) => LongWaterBreathing,
        (Poison, Redstone) => LongPoison,
        (Regeneration, Redstone) => LongRegeneration,
        (Strength, Redstone) => LongStrength,
        (Weakness, Redstone) => LongWeakness,
        (SlowFalling, Redstone) => LongSlowFalling,
        (Leaping, GlowstoneDust) => StrongLeaping,
        (Slowness, GlowstoneDust) => StrongSlowness,
        (TurtleMaster, GlowstoneDust) => StrongTurtleMaster,
        (Swiftness, GlowstoneDust) => StrongSwiftness,
        (Healing, GlowstoneDust) => StrongHealing,
        (Harming, GlowstoneDust) => StrongHarming,
        (Poison, GlowstoneDust) => StrongPoison,
        (Regeneration, GlowstoneDust) => StrongRegeneration,
        (Strength, GlowstoneDust) => StrongStrength,
        (Water, FermentedSpiderEye) => Weakness,
        (NightVision, FermentedSpiderEye) => Invisibility,
        (LongNightVision, FermentedSpiderEye) => LongInvisibility,
        (Swiftness | Leaping, FermentedSpiderEye) => Slowness,
        (LongSwiftness | LongLeaping, FermentedSpiderEye) => LongSlowness,
        (Healing | Poison | LongPoison, FermentedSpiderEye) => Harming,
        (StrongHealing | StrongPoison, FermentedSpiderEye) => StrongHarming,
        _ => return None,
    };
    Some(BrewingPotion { kind, ..potion })
}

const BREW_TIME_TICKS: u16 = 400;

const BREW_FUEL_PER_POWDER: u8 = 20;

#[derive(Clone, Debug, Default, PartialEq)]
struct BrewingStand {
    bottles: [Option<BrewingPotion>; 3],
    ingredient: Option<(BrewingIngredient, u8)>,
    blaze_powder: u8,
    fuel: u8,
    brew_time: u16,
    active_ingredient: Option<BrewingIngredient>,
}

#[derive(Debug, PartialEq, Eq)]
enum BrewingTick {
    Idle,
    Started,
    Cancelled,
    Completed { ejected_glass_bottle: bool },
}

impl BrewingStand {
    fn tick(&mut self) -> BrewingTick {
        if self.fuel == 0 && self.blaze_powder > 0 {
            self.blaze_powder -= 1;
            self.fuel = BREW_FUEL_PER_POWDER;
        }

        let ingredient = self.ingredient.filter(|&(_, count)| count > 0);
        let mixes = self
            .bottles
            .map(|bottle| brew_potion(bottle?, ingredient?.0));
        let brewable = mixes.iter().any(Option::is_some);
        if self.brew_time > 0 {
            self.brew_time -= 1;
            // Vanilla completes a valid mix on the last tick before checking for a swap.
            if let Some((item, count)) = ingredient.filter(|_| self.brew_time == 0 && brewable) {
                for (slot, mix) in self.bottles.iter_mut().zip(mixes) {
                    if mix.is_some() {
                        *slot = mix;
                    }
                }
                let remainder = item == BrewingIngredient::DragonBreath;
                self.ingredient = if count > 1 {
                    Some((item, count - 1))
                } else {
                    remainder.then_some((BrewingIngredient::GlassBottle, 1))
                };
                self.active_ingredient = None;
                BrewingTick::Completed {
                    ejected_glass_bottle: remainder && count > 1,
                }
            } else if !brewable || ingredient.map(|(item, _)| item) != self.active_ingredient {
                self.brew_time = 0;
                self.active_ingredient = None;
                BrewingTick::Cancelled
            } else {
                BrewingTick::Idle
            }
        } else if brewable && self.fuel > 0 {
            self.fuel -= 1;
            self.brew_time = BREW_TIME_TICKS;
            self.active_ingredient = ingredient.map(|(item, _)| item);
            BrewingTick::Started
        } else {
            BrewingTick::Idle
        }
    }
}

fn brewing_window_properties(stand: &BrewingStand) -> [WindowPropertyUpdate; 2] {
    [
        WindowPropertyUpdate {
            property: 0,
            value: stand.brew_time as i16,
        },
        WindowPropertyUpdate {
            property: 1,
            value: i16::from(stand.fuel),
        },
    ]
}

#[derive(Clone, Debug, Default, PartialEq)]
struct BrewingMenu {
    slots: [Stack; 5],
}

impl BrewingMenu {
    /// Handle a primary or secondary pickup click on a stand slot. The
    /// stand's block entity owns these five stacks when a menu is open.
    fn click_slot(&mut self, slot: i16, button: i8, cursor: &mut Stack) -> bool {
        let Ok(slot) = usize::try_from(slot) else {
            return false;
        };
        let Some(target) = self.slots.get_mut(slot) else {
            return false;
        };
        if !matches!(button, 0 | 1) {
            return false;
        }

        if cursor.1 == 0 {
            if target.1 == 0 {
                return false;
            }
            let count = if button == 0 {
                target.1
            } else {
                target.1.div_ceil(2)
            };
            *cursor = (target.0, count, target.2.clone());
            consume_menu_stack(target, count);
            return true;
        }

        let same_item = target.0 == cursor.0
            && target.2.len() == cursor.2.len()
            && target
                .2
                .iter()
                .all(|(id, data)| comp_get(&cursor.2, *id) == Some(data.as_slice()));
        let maximum = stack_max_of(cursor) as u8;
        let limit = match (slot, item_to_name(cursor.0)) {
            (0..=2, Some("potion" | "splash_potion" | "lingering_potion" | "glass_bottle")) => 1,
            (3, Some(name)) if BrewingIngredient::from_item(name).is_some() => maximum,
            (4, Some("blaze_powder")) => maximum,
            _ => {
                // A returned glass bottle cannot be placed in the ingredient
                // slot, but its contents can refill a matching carried stack.
                let moved = target.1.min(maximum.saturating_sub(cursor.1));
                if !same_item || moved == 0 {
                    return false;
                }
                cursor.1 += moved;
                consume_menu_stack(target, moved);
                return true;
            }
        };

        if target.1 == 0 || same_item {
            let requested = if button == 0 { cursor.1 } else { 1 };
            let moved = requested.min(limit.saturating_sub(target.1));
            if moved == 0 {
                return false;
            }
            *target = (cursor.0, target.1 + moved, cursor.2.clone());
            consume_menu_stack(cursor, moved);
            true
        } else if cursor.1 <= limit {
            std::mem::swap(cursor, target);
            true
        } else {
            false
        }
    }
}

const COMP_ARMOR_TRIM: i64 = 35;

// Registry order in the 1.21.1 Configuration packet capture.
const TRIM_PATTERNS: &[&str] = &[
    "bolt",
    "coast",
    "dune",
    "eye",
    "flow",
    "host",
    "raiser",
    "rib",
    "sentry",
    "shaper",
    "silence",
    "snout",
    "spire",
    "tide",
    "vex",
    "ward",
    "wayfinder",
    "wild",
];

const TRIM_MATERIAL_ITEMS: &[&str] = &[
    "amethyst_shard",
    "copper_ingot",
    "diamond",
    "emerald",
    "gold_ingot",
    "iron_ingot",
    "lapis_lazuli",
    "netherite_ingot",
    "quartz",
    "redstone",
];

/// Preview a smithing recipe with one output item and the base stack's component patch.
fn smithing_result(template: &Stack, base: &Stack, addition: &Stack) -> Option<Stack> {
    if template.1 == 0 || base.1 == 0 || addition.1 == 0 {
        return None;
    }
    let template = item_to_name(template.0)?;
    let base_item = item_to_name(base.0)?;
    let addition = item_to_name(addition.0)?;
    let mut result = (base.0, 1, base.2.clone());
    if template == "netherite_upgrade_smithing_template" && addition == "netherite_ingot" {
        let (tier, kind) = tool_parts(base_item).or_else(|| armor_parts(base_item))?;
        if tier != "diamond" {
            return None;
        }
        result.0 = name_to_item(&format!("netherite_{kind}"))?;
        return Some(result);
    }

    armor_parts(base_item)?;
    let pattern = template.strip_suffix("_armor_trim_smithing_template")?;
    let pattern_id = TRIM_PATTERNS.iter().position(|name| *name == pattern)?;
    let material_id = TRIM_MATERIAL_ITEMS
        .iter()
        .position(|name| *name == addition)?;

    // Holder streams reserve zero for inline definitions. Both registry IDs fit in one byte.
    let trim = [material_id as u8 + 1, pattern_id as u8 + 1, 1];
    let current = comp_get(&base.2, COMP_ARMOR_TRIM);
    if current.and_then(|data| data.get(..2)) == Some(&trim[..2]) {
        return None;
    }
    comp_set(&mut result.2, COMP_ARMOR_TRIM, trim.to_vec());
    Some(result)
}

#[derive(Default)]
struct SmithingMenu {
    template: Stack,
    base: Stack,
    addition: Stack,
}

#[cfg(test)]
impl SmithingMenu {
    fn result(&self) -> Option<Stack> {
        smithing_result(&self.template, &self.base, &self.addition)
    }

    fn take_result(&mut self, can_receive: impl FnOnce(&Stack) -> bool) -> Option<Stack> {
        let result = self.result().filter(can_receive)?;
        for stack in [&mut self.template, &mut self.base, &mut self.addition] {
            consume_menu_stack(stack, 1);
        }
        Some(result)
    }
}

fn consume_menu_stack(stack: &mut Stack, count: u8) {
    stack.1 = stack.1.saturating_sub(count);
    if stack.1 == 0 {
        *stack = Stack::default();
    }
}

/// One linear piece of vanilla's XP cost curve. `first_cost` is the cost at
/// `start_level`, `cost_step` is the per-level increment, and `total_at_start`
/// is the exact cumulative cost of reaching the piece boundary.
#[derive(Clone, Copy)]
struct XpCurveSegment {
    start_level: i32,
    first_cost: i64,
    cost_step: i64,
    total_at_start: i64,
}

const XP_CURVE_SEGMENTS: [XpCurveSegment; 3] = [
    XpCurveSegment {
        start_level: 0,
        first_cost: 7,
        cost_step: 2,
        total_at_start: 0,
    },
    XpCurveSegment {
        start_level: 15,
        first_cost: 37,
        cost_step: 5,
        total_at_start: 315,
    },
    XpCurveSegment {
        start_level: 30,
        first_cost: 112,
        cost_step: 9,
        total_at_start: 1395,
    },
];

fn xp_curve_segment(level: i32) -> XpCurveSegment {
    if level >= XP_CURVE_SEGMENTS[2].start_level {
        XP_CURVE_SEGMENTS[2]
    } else if level >= XP_CURVE_SEGMENTS[1].start_level {
        XP_CURVE_SEGMENTS[1]
    } else {
        XP_CURVE_SEGMENTS[0]
    }
}

fn xp_for_next_level(level: i32) -> i64 {
    let segment = xp_curve_segment(level);
    segment.first_cost
        + (i64::from(level) - i64::from(segment.start_level)) * segment.cost_step
}

/// Exact cumulative cost of reaching `level`, evaluated as the arithmetic
/// series `n * a + b * n * (n - 1) / 2` inside its linear curve segment.
fn total_xp_for_level(level: i32) -> i64 {
    if level <= 0 {
        return 0;
    }
    let segment = xp_curve_segment(level);
    let n = u128::from((level - segment.start_level) as u32);
    let first_cost = segment.first_cost as u128;
    let cost_step = segment.cost_step as u128;
    (segment.total_at_start as u128
        + n * first_cost
        + cost_step * n * n.saturating_sub(1) / 2) as i64
}

fn xp_needed_for_next_level(level: i32) -> i64 {
    xp_for_next_level(level)
}

fn xp_points_for_level(level: i32) -> i64 {
    total_xp_for_level(level)
}

/// /xp command state, with the level bar tracked separately from total XP.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PlayerXpState {
    pub level: i32,
    pub progress: f32,
    pub total_experience: i32,
}

enum ExperienceUnit {
    Levels,
    Points,
}

#[derive(Debug, PartialEq, Eq)]
enum ExperienceSetError {
    NegativeAmount,
    PointsOutOfRange,
}

impl PlayerXpState {
    // Player#getXpNeededForNextLevel uses Java int arithmetic.
    fn points_to_next_level(&self) -> i32 {
        xp_needed_for_next_level(self.level) as i32
    }

    fn give_experience_points(&mut self, pts: i32) {
        self.progress += pts as f32 / self.points_to_next_level() as f32;
        self.total_experience = self.total_experience.wrapping_add(pts).max(0);
        while self.progress < 0.0 {
            let below = self.progress * self.points_to_next_level() as f32;
            if self.level > 0 {
                self.give_experience_levels(-1);
                self.progress = 1.0 + below / self.points_to_next_level() as f32;
            } else {
                self.give_experience_levels(-1);
                self.progress = 0.0;
            }
        }
        while self.progress >= 1.0 {
            self.progress = (self.progress - 1.0) * self.points_to_next_level() as f32;
            self.give_experience_levels(1);
            self.progress /= self.points_to_next_level() as f32;
        }
    }

    fn give_experience_levels(&mut self, delta: i32) {
        let new_level = self.level.wrapping_add(delta);
        if new_level < 0 {
            self.level = 0;
            self.progress = 0.0;
            self.total_experience = 0;
        } else {
            self.level = new_level;
        }
    }

    fn set(&mut self, amount: i32, unit: ExperienceUnit) -> Result<(), ExperienceSetError> {
        if amount < 0 {
            return Err(ExperienceSetError::NegativeAmount);
        }
        match unit {
            ExperienceUnit::Levels => self.level = amount,
            ExperienceUnit::Points => {
                let needed = self.points_to_next_level();
                if amount >= needed {
                    return Err(ExperienceSetError::PointsOutOfRange);
                }
                let needed = needed as f32;
                self.progress = (amount as f32 / needed).clamp(0.0, (needed - 1.0) / needed);
            }
        }
        Ok(())
    }

    fn query_experience_points(&self) -> i32 {
        (self.progress * self.points_to_next_level() as f32).floor() as i32
    }

    fn query_experience_levels(&self) -> i32 {
        self.level
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HungerDifficulty {
    Peaceful,
    Easy,
    Normal,
    Hard,
}

#[derive(Debug)]
struct FoodData {
    food_level: i32,
    last_food_level: i32,
    saturation: f32,
    exhaustion: f32,
    tick_timer: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FoodTick {
    None,
    Heal(f32),
    Starve,
}

impl Default for FoodData {
    fn default() -> Self {
        Self {
            food_level: 20,
            last_food_level: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            tick_timer: 0,
        }
    }
}

impl FoodData {
    /// The saturation argument is the food's absolute saturation gain.
    fn values_after_eating(
        food_level: i32,
        saturation: f32,
        nutrition: i32,
        saturation_gain: f32,
    ) -> (i32, f32) {
        let food_level = food_level.wrapping_add(nutrition).clamp(0, 20);
        let saturation = (saturation + saturation_gain).clamp(0.0, food_level as f32);
        (food_level, saturation)
    }

    fn add_exhaustion(&mut self, amount: f32) {
        self.exhaustion += amount;
        if self.exhaustion > 40.0 {
            self.exhaustion = 40.0;
        }
    }

    /// Run once per game tick after adding movement and Hunger effect exhaustion.
    /// Apply the returned healing or starvation damage through the player before
    /// the next tick, then synchronize food, saturation and health.
    fn tick(
        &mut self,
        health: f32,
        max_health: f32,
        difficulty: HungerDifficulty,
        natural_regeneration: bool,
    ) -> FoodTick {
        self.last_food_level = self.food_level;
        if self.exhaustion > 4.0 {
            self.exhaustion -= 4.0;
            if self.saturation > 0.0 {
                self.saturation = (self.saturation - 1.0).max(0.0);
            } else if difficulty != HungerDifficulty::Peaceful {
                self.food_level = self.food_level.wrapping_sub(1).max(0);
            }
        }

        let can_heal = natural_regeneration && health > 0.0 && health < max_health;
        if can_heal && self.food_level >= 20 && self.saturation > 0.0 {
            self.tick_timer = self.tick_timer.wrapping_add(1);
            if self.tick_timer >= 10 {
                let spent = self.saturation.min(6.0);
                self.add_exhaustion(spent);
                self.tick_timer = 0;
                return FoodTick::Heal(spent / 6.0);
            }
        } else if can_heal && self.food_level >= 18 {
            self.tick_timer = self.tick_timer.wrapping_add(1);
            if self.tick_timer >= 80 {
                self.add_exhaustion(6.0);
                self.tick_timer = 0;
                return FoodTick::Heal(1.0);
            }
        } else if self.food_level <= 0 {
            self.tick_timer = self.tick_timer.wrapping_add(1);
            if self.tick_timer >= 80 {
                self.tick_timer = 0;
                if health > 10.0
                    || difficulty == HungerDifficulty::Hard
                    || (health > 1.0 && difficulty == HungerDifficulty::Normal)
                {
                    return FoodTick::Starve;
                }
            }
        } else {
            self.tick_timer = 0;
        }
        FoodTick::None
    }
}

// ---------- P2: advancement rewards + remaining live gamerules ----------
//
// Every read goes through `gamerule_live_value` (world_mechanisms.rs): the
// atomic registry `/gamerule` writes first, then the stored command map —
// the same state the command reports and mutates.

/// The `rewards` object of a vanilla advancement JSON: experience to grant,
/// recipe ids to unlock in the player's book, loot tables to roll into drops
/// at the player's feet, and an optional function to run as the player.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AdvancementRewards {
    experience: i32,
    recipes: Vec<String>,
    loot: Vec<String>,
    function: Option<String>,
}

/// `Advancement.performRewards`: a freshly completed advancement pays its
/// rewards once — XP through the session bar, recipe unlocks through the
/// same `0x41` path `/recipe give` uses, loot rolled into drops at the
/// player, and the function hook run with the player as the command source.
fn apply_advancement_rewards(client: &Arc<Client>, rewards: &AdvancementRewards) {
    if rewards.experience != 0 {
        let _ = send_player_xp(client, |xp| add_player_xp_points(xp, rewards.experience));
    }
    if !rewards.recipes.is_empty() {
        let universe: Vec<String> = recipe_ids().lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
        let packets = {
            let mut books = recipe_books().lock().unwrap_or_else(|e| e.into_inner());
            let book = books
                .entry(client.uuid)
                .or_default();
            rewards
                .recipes
                .iter()
                .filter_map(|id| {
                    exec_recipe_command(book, RecipeCommandVerb::Give, &universe, id)
                })
                .flat_map(|outcome| outcome.packets)
                .collect::<Vec<_>>()
        };
        for payload in packets {
            if let Ok(mut socket) = client.sock.lock() {
                let _ = send_packet(&mut socket, 0x41, payload);
            }
        }
    }
    if !rewards.loot.is_empty() {
        let (x, y, z, ..) = *client.pos.lock().unwrap_or_else(|e| e.into_inner());
        // `AdvancementRewards.grant`: each `loot` entry is a whole loot table
        // rolled under `LootContextParamSets.ADVANCEMENT_REWARD` with
        // `THIS_ENTITY` the awarding player and `ORIGIN` their position, then
        // handed to the player as drops. The generic evaluator answers entry
        // weights, nested tables and the component functions the bounded pool
        // model used to drop. The type comes from the entity registry (no client
        // probe): this runs under the advancement-store guard.
        let context = crate::chest_loot::LootContext {
            this_entity_type: name_to_etype("player").and_then(loot_entity_type),
            ..Default::default()
        };
        for table in &rewards.loot {
            let mut rng = crate::generation_math::Lcg::new(world_rng::next_u64());
            let Some(items) =
                crate::chest_loot::evaluate_loot_table_by_id(table, &context, &mut rng)
            else {
                crate::chest_loot::note_unmounted_loot_table("advancement reward", table);
                continue;
            };
            let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
            for (item, cnt, comps) in items
                .iter()
                .filter_map(|item| loot_item_to_stack_logged(item, None))
            {
                spawn_drop_in_dim(
                    Drop {
                        eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                        x,
                        y,
                        z,
                        item,
                        cnt,
                        comps,
                        age: 0,
                        target: Some(client.uuid),
                        thrower: None,
                    },
                    dim,
                );
                // Vanilla `AdvancementRewards.grant`: `SoundEvents.ITEM_PICKUP`
                // with volume 0.2 and `((nextFloat - nextFloat) * 0.7 + 1.0) * 2.0`.
                let pitch = ((rng.next_f32() - rng.next_f32()) * 0.7 + 1.0) * 2.0;
                const ITEM_PICKUP_SOUND: &str = "minecraft:entity.item.pickup";
                broadcast_entity_sound_at(
                    client.eid,
                    ITEM_PICKUP_SOUND,
                    SOUND_SOURCE_PLAYERS,
                    0.2,
                    pitch,
                );
            }
        }
    }
    if let Some(function) = &rewards.function {
        run_function(function, Some(client.clone()), &mut None);
    }
}

/// Grant-path hook called when an advancement completes for `player`: the
/// spec on the definition resolves to the rewards the live client receives.
/// A player who is offline earns nothing — matching the delta, which also
/// only ships to a connected session.
fn live_grant_advancement_rewards(player: &str, advancement_id: &str) {
    let Some(spec) = advancement_reward_spec(advancement_id) else {
        return;
    };
    let Some(client) = client_snapshot()
        .into_iter()
        .find(|client| client.name == player)
    else {
        return;
    };
    apply_advancement_rewards(&client, &spec.to_rewards());
}

/// `GameRules.RULE_ANNOUNCE_ADVANCEMENTS`: whether a grant writes the
/// "<player> has made the advancement" line to chat — the live broadcast
/// reads the same atomic this accessor exposes.
#[cfg(test)]
fn announce_advancements_enabled() -> bool {
    gamerule_live_value("announceAdvancements") != 0
}

/// The four environmental damage rules plus `naturalRegeneration` all gate
/// whole damage/regen arms in vanilla `Player.tick`/`hurt`: when the rule is
/// off the event simply does not happen.
#[cfg(test)]
fn player_damage_rule_enabled(name: &str) -> bool {
    gamerule_live_value(name) != 0
}

#[cfg(test)]
fn drowning_damage_enabled() -> bool {
    player_damage_rule_enabled("drowningDamage")
}

#[cfg(test)]
fn fall_damage_enabled() -> bool {
    player_damage_rule_enabled("fallDamage")
}

#[cfg(test)]
fn fire_damage_enabled() -> bool {
    player_damage_rule_enabled("fireDamage")
}

#[cfg(test)]
fn freeze_damage_enabled() -> bool {
    player_damage_rule_enabled("freezeDamage")
}

#[cfg(test)]
fn natural_regeneration_enabled() -> bool {
    player_damage_rule_enabled("naturalRegeneration")
}

/// Vanilla's rule-gated damage arms return no damage at all when the rule is
/// off — there is no partial or reduced mode.
#[cfg(test)]
fn eval_environmental_damage(rule_enabled: bool, raw_damage: f32) -> f32 {
    if rule_enabled {
        raw_damage
    } else {
        0.0
    }
}

/// `GameRules.RULE_DO_IMMEDIATE_RESPAWN`: death screens skip the respawn
/// button and revive the player on the spot.
#[cfg(test)]
fn do_immediate_respawn_enabled() -> bool {
    gamerule_live_value("doImmediateRespawn") != 0
}

/// `GameRules.RULE_DO_LIMITED_CRAFTING`: crafting is restricted to recipes
/// the player's book has unlocked.
fn do_limited_crafting_enabled() -> bool {
    gamerule_live_value("doLimitedCrafting") != 0
}

/// `ServerRecipeBook`-style check: with `doLimitedCrafting` on only an
/// unlocked recipe may produce a result; off means everything crafts.
fn eval_limited_crafting_allowed(limited_crafting: bool, recipe_unlocked: bool) -> bool {
    !limited_crafting || recipe_unlocked
}

/// `spawnRadius`: the half-width of the square around the world spawn a
/// respawning player scatters into.
pub(crate) fn spawn_radius_blocks() -> i32 {
    if SAFE_WORLD_SPAWN_ACTIVE.load(Ordering::Relaxed)
        || std::env::var("MEGU_SAFE_SPAWN").as_deref() == Ok("1")
    {
        return 0;
    }
    gamerule_live_value("spawnRadius").max(0)
}

/// `ServerPlayer.adjustSpawnLocation`'s candidate walk over the
/// `(2r + 1)^2` square: cell `(start + step * i) % area` for `i` in
/// `0..area`, with `step = area - 1` for an area up to 16 and 17 otherwise
/// (`getCoprime`), as `(dx, dz)` offsets from the world spawn.
pub(crate) fn spawn_scatter_offsets(
    radius: i32,
    start_roll: u32,
) -> impl Iterator<Item = (i32, i32)> {
    let side = i64::from(radius.max(0)) * 2 + 1;
    let area = (side * side).min(i64::from(i32::MAX)) as i32;
    let step = if area <= 16 { area - 1 } else { 17 };
    let start = (start_roll % area as u32) as i32;
    let side = side as i32;
    (0..area).map(move |i| {
        // Java `int` arithmetic: both the multiply and the add wrap.
        let cell = start.wrapping_add(step.wrapping_mul(i)).rem_euclid(area);
        (cell % side - radius, cell / side - radius)
    })
}

/// A fresh unseeded value, the role of `RandomSource.create()`
/// (`RandomSupport.generateUniqueSeed`): process-unique and time-mixed,
/// independent of the saved deterministic world stream.
fn throwaway_random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // `RandomState` keys itself per process from the OS entropy source, so the
    // pair (process key, counter) is already unique per process and per call;
    // vanilla's time-mixing adds nothing the OS key does not cover and the
    // wall clock cannot be saved, replayed or compared.
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.finish()
}

/// The standing player box at a block position (`atBottomCenterOf`).
fn player_box_at(x: i32, y: i32, z: i32) -> ([f64; 3], [f64; 3]) {
    let (cx, cz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
    let y = f64::from(y);
    ([cx - 0.3, y, cz - 0.3], [cx + 0.3, y + 1.8, cz + 0.3])
}

fn player_box_free(x: i32, y: i32, z: i32) -> bool {
    let (min, max) = player_box_at(x, y, z);
    !aabb_collides_blocks(min, max)
}

/// `ServerPlayer.adjustSpawnLocation` around `world_spawn` in `dim`: in a
/// skylit dimension outside Adventure, walk the `spawnRadius` square
/// (clamped to the border distance, at least 1) and take the first
/// `getOverworldRespawnPos` column whose player box is free; otherwise keep
/// the spawn and nudge it up out of collision, then down onto the ground.
/// Worlds without the vanilla generator keep their exact spawn.
pub(crate) fn resolve_safe_world_spawn_pos(
    dim: DimId,
    world_spawn: (f64, f64, f64, f32),
) -> (f64, f64, f64, f32) {
    if !worldgen::enabled() {
        return world_spawn;
    }
    let (sx, sy, sz) = (
        world_spawn.0.floor() as i32,
        world_spawn.1.floor() as i32,
        world_spawn.2.floor() as i32,
    );
    let at = |(x, y, z): (i32, i32, i32)| (f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5, world_spawn.3);
    if worldgen::dimension_facts(dim).has_skylight && default_game_mode() != 2 {
        let mut radius = spawn_radius_blocks();
        let border = {
            let state = *world_border().lock().unwrap_or_else(|e| e.into_inner());
            state
                .distance_to_border(f64::from(sx), f64::from(sz), border_now_ms())
                .floor() as i32
        };
        if border < radius {
            radius = border;
        }
        if border <= 1 {
            radius = 1;
        }
        let side = i64::from(radius) * 2 + 1;
        let area = (side * side).min(i64::from(i32::MAX)) as u32;
        // Vanilla draws from a throwaway `RandomSource.create()`, never from
        // a persistent stream, so the saved world RNG must not advance here.
        let start = (throwaway_random_u64() % u64::from(area)) as u32;
        for (dx, dz) in spawn_scatter_offsets(radius, start) {
            if let Some(found) = overworld_respawn_pos(dim, sx + dx, sz + dz) {
                if player_box_free(found.0, found.1, found.2) {
                    return at(found);
                }
            }
        }
    }
    let max_y = dim.min_y() + dim.height();
    let mut y = sy;
    while !player_box_free(sx, y, sz) && y < max_y - 1 {
        y += 1;
    }
    while player_box_free(sx, y - 1, sz) && y > dim.min_y() + 1 {
        y -= 1;
    }
    at((sx, y, sz))
}

/// `playersNetherPortalDefaultDelay` / `playersNetherPortalCreativeDelay`:
/// game ticks a player stands inside a portal before the dimension change —
/// 80 in survival, 1 in creative by default.
fn players_nether_portal_delay_ticks(creative: bool) -> i32 {
    gamerule_live_value(if creative {
        "playersNetherPortalCreativeDelay"
    } else {
        "playersNetherPortalDefaultDelay"
    })
    .max(0)
}

#[cfg(test)]
mod player_mechanisms_tests {
    use super::*;

    #[test]
    fn eating_clamps_saturation_to_the_updated_food_level() {
        assert_eq!(FoodData::values_after_eating(4, 3.0, 2, 4.0), (6, 6.0));
        assert_eq!(FoodData::values_after_eating(17, 5.0, 8, 12.0), (20, 17.0));
        assert_eq!(FoodData::values_after_eating(2, 1.0, -3, -2.0), (0, 0.0));
    }

    fn stack(item: &str, count: u8) -> Stack {
        (
            name_to_item(item).expect("test item in registry"),
            count,
            Vec::new(),
        )
    }

    fn enchanted_stack(item: &str, enchantments: &[(&str, i64)]) -> Stack {
        let mut result = stack(item, 1);
        let list: Vec<_> = enchantments
            .iter()
            .map(|&(name, level)| (enchant_id(name).unwrap(), level))
            .collect();
        let component = crafting_enchantment_component(&result);
        comp_set(&mut result.2, component, enchantments_data(&list, true));
        result
    }

    #[test]
    fn bookshelves_use_the_two_layer_ring_and_same_height_gap() {
        let table = (100, 60, -30);
        let shelves = [
            (98, 60, -31),
            (98, 61, -31),
            (102, 61, -28),
            (99, 60, -31), // Inner ring.
            (98, 62, -31), // Above the ring.
        ];
        let is_shelf = |x, y, z| shelves.contains(&(x, y, z));
        assert_eq!(
            count_enchanting_bookshelves(table, is_shelf, |_, _, _| true),
            3
        );
        let transmits = |x, y, z| (x, y, z) != (99, 60, -30);
        assert_eq!(count_enchanting_bookshelves(table, is_shelf, transmits), 2);
        // `EnchantmentMenu` counts every valid shelf; the 15-shelf cap lives in
        // `EnchantmentHelper.getEnchantmentCost`, so a full ring reports 32 and
        // `enchantment_cost` clamps it before drawing.
        assert_eq!(
            count_enchanting_bookshelves(table, |_, _, _| true, |_, _, _| true),
            32
        );
    }

    #[test]
    fn enchantment_costs_match_java_seed_vectors_and_slot_bounds() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        if !item_facts_test_ready() {
            return;
        }
        let costs = |seed, shelves, enchantability| {
            let mut rng = generation_math::Lcg::new(seed);
            std::array::from_fn(|slot| enchantment_cost(&mut rng, slot, shelves, enchantability))
        };
        assert_eq!(costs(12345, 0, 10), [1, 6, 7]);
        assert_eq!(costs(12345, 7, 10), [3, 13, 14]);
        assert_eq!(costs(12345, 15, 10), [6, 20, 30]);
        assert_eq!(costs(12345, 32, 10), [6, 20, 30]);
        assert_eq!(costs((-42i64) as u64, 0, 10), [1, 1, 3]);
        assert_eq!(costs((-42i64) as u64, 7, 10), [3, 7, 14]);
        assert_eq!(costs((-42i64) as u64, 15, 10), [5, 13, 30]);
        assert_eq!(costs(12345, 15, 0), [0; 3]);
        assert_eq!(costs(12345, 15, -1), [0; 3]);
        for seed in 0..128 {
            let [first, second, third] = costs(seed, 15, 1);
            assert!((2..=10).contains(&first));
            assert!((6..=21).contains(&second));
            assert_eq!(third, 30);
        }

        let diamond_sword = stack("diamond_sword", 1);
        let offers = enchanting_offers(&diamond_sword, 12345, 15);
        assert_eq!(
            offers.each_ref().map(|offer| offer.required_level),
            [6, 20, 30]
        );
        for offer in offers {
            assert!(offer.enchantments.contains(&offer.clue.unwrap()));
            assert!(offer
                .enchantments
                .iter()
                .all(|&(id, _)| id != enchant_id("mending").unwrap()));
        }
        assert_eq!(
            enchanting_offers(&stack("dirt", 1), 12345, 15).map(|offer| offer.required_level),
            [0; 3]
        );
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn anvil_no_operation_still_reports_the_prior_work_sum() {
        // `createResult` writes the clamped `prior + operation` sum to the
        // window property before `if (i <= 0) result = EMPTY` empties the
        // output, so a preview with nothing to do still shows the price.
        let mut left = stack("diamond_sword", 1);
        comp_set_varint(&mut left.2, COMP_PRIOR_WORK, 16);
        assert_eq!(
            anvil_result_with_cost(&left, Some(&Stack::default()), None, false),
            (16, Err(AnvilError::InvalidInput))
        );
        // Both inputs contribute, exactly like `l += prior(0) + prior(1)`.
        let mut right = stack("diamond_sword", 1);
        comp_set_varint(&mut right.2, COMP_PRIOR_WORK, 5);
        assert_eq!(anvil_result_with_cost(&left, Some(&right), None, true).0, 21);
        // A fresh item has nothing to charge, so the window still reads zero.
        assert_eq!(
            anvil_result_with_cost(&stack("diamond_sword", 1), None, None, false),
            (0, Err(AnvilError::InvalidInput))
        );

        // The menu reports the same property it would charge for a real repair.
        let mut menu = AnvilMenu {
            left,
            right: Stack::default(),
            ..AnvilMenu::default()
        };
        assert_eq!(
            menu.result_with_cost("Diamond Sword", false),
            (16, Err(AnvilError::InvalidInput))
        );
        assert_eq!(anvil_window_properties(16)[0].value, 16);
        comp_set_varint(&mut menu.left.2, COMP_DAMAGE, 100);
        menu.right = stack("diamond", 1);
        assert_eq!(menu.result_with_cost("Diamond Sword", false).0, 17);
    }

    #[test]
    fn anvil_accepts_an_already_enchanted_book_in_the_left_slot() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");// `canStoreEnchantments` is `has(enchanted_book ? STORED_ENCHANTMENTS :
        // ENCHANTMENTS)`, and an enchanted book carries `stored_enchantments`, so
        // `createResult`'s opening guard cannot refuse it — refusing would take
        // renaming and book re-merging away from every player.
        let mut left = enchanted_stack("enchanted_book", &[("mending", 1)]);
        comp_set_varint(&mut left.2, COMP_PRIOR_WORK, 3);
        assert_eq!(
            enchantments_get(&left.2),
            Vec::new(),
            "an enchanted book keeps its enchantments in stored_enchantments"
        );

        let mut menu = AnvilMenu {
            left: left.clone(),
            ..AnvilMenu::default()
        };
        assert!(menu.rename("Mending"));
        let result = menu.result("Enchanted Book", false).unwrap();
        assert_eq!(result.level_cost, 4);
        assert_eq!(
            comp_get(&result.stack.2, COMP_CUSTOM_NAME),
            Some(nbt_string("Mending").as_slice())
        );
        assert_eq!(
            comp_get(&result.stack.2, COMP_STORED_ENCHANTMENTS),
            comp_get(&left.2, COMP_STORED_ENCHANTMENTS)
        );

        // Merging a second book into it is likewise not rejected: mending caps at
        // I, so the merge costs the book weight (`anvil_cost` 4 / 2) for one
        // level on top of the 3 prior-work levels.
        let merged = anvil_result(
            &left,
            Some(&enchanted_stack("enchanted_book", &[("mending", 1)])),
            None,
            false,
        );
        assert_eq!(merged.unwrap().level_cost, 3 + 2);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn anvil_stacked_left_enchant_is_too_expensive_in_survival_but_rename_works() {
        let book = enchanted_stack("enchanted_book", &[("mending", 1)]);

        // Stacked left-slot + enchanted book is refused as Too Expensive (cost >= 40) in survival.
        let stacked_sword = stack("diamond_sword", 2);
        let (cost, survival) = anvil_result_with_cost(&stacked_sword, Some(&book), None, false);
        assert!(cost >= 40, "stacked left enchant must report cost >= 40, got {cost}");
        assert_eq!(survival, Err(AnvilError::TooExpensive(cost)));

        // Creative bypasses the >= 40 survival cap.
        let (creative_cost, creative) =
            anvil_result_with_cost(&stacked_sword, Some(&book), None, true);
        assert!(creative_cost >= 40);
        assert!(creative.is_ok());

        // Single left-slot + enchanted book succeeds normally in survival.
        let single_sword = stack("diamond_sword", 1);
        let single = anvil_result(&single_sword, Some(&book), None, false)
            .expect("single left-slot enchant must succeed");
        assert_eq!(single.level_cost, 2);

        // Pure rename of a stacked item still succeeds normally in survival.
        let stacked_gems = stack("diamond", 64);
        let renamed = anvil_result(&stacked_gems, None, Some("Shiny Stack"), false)
            .expect("pure rename of a stacked item must succeed");
        assert_eq!(renamed.level_cost, 1);
        assert_eq!(renamed.right_consumed, 0);
        assert_eq!(renamed.stack.1, 64);
    }

    #[test]
    fn anvil_prior_work_never_wraps_past_the_int_limit() {
        // `AnvilMenu.calculateIncreasedRepairCost`:
        // `Math.min((long)cost * 2 + 1, Integer.MAX_VALUE)`.
        assert_eq!(next_repair_cost(0, 0), 1);
        assert_eq!(next_repair_cost(1, 0), 3);
        assert_eq!(next_repair_cost(3, 7), 15);
        assert_eq!(next_repair_cost(i32::MAX, 0), i32::MAX);
        assert_eq!(next_repair_cost(1 << 30, 1 << 30), i32::MAX);
        assert!(next_repair_cost(i32::MAX, i32::MAX) > 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn anvil_material_repair_progression_reaches_the_survival_limit() {
        let mut sword = stack("diamond_sword", 1);
        let diamonds = stack("diamond", 2);
        for (prior, next) in [(0, 1), (1, 3), (3, 7), (7, 15), (15, 31), (31, 63)] {
            comp_set_varint(&mut sword.2, COMP_DAMAGE, 1);
            let result = anvil_result(&sword, Some(&diamonds), None, false).unwrap();
            assert_eq!(result.level_cost, prior + 1);
            assert_eq!(result.right_consumed, 1);
            assert_eq!(comp_varint(&result.stack.2, COMP_DAMAGE), Some(0));
            assert_eq!(comp_varint(&result.stack.2, COMP_PRIOR_WORK), Some(next));
            sword = result.stack;
        }

        comp_set_varint(&mut sword.2, COMP_DAMAGE, 1000);
        assert_eq!(
            anvil_result(&sword, Some(&diamonds), None, false),
            Err(AnvilError::TooExpensive(65))
        );
        let creative = anvil_result(&sword, Some(&diamonds), None, true).unwrap();
        assert_eq!(creative.level_cost, 65);
        assert_eq!(creative.right_consumed, 2);
        assert_eq!(comp_varint(&creative.stack.2, COMP_DAMAGE), Some(220));
        assert_eq!(comp_varint(&creative.stack.2, COMP_PRIOR_WORK), Some(127));
        assert_eq!(comp_varint(&sword.2, COMP_DAMAGE), Some(1000));

        let renamed = anvil_result(&sword, None, Some("Old Faithful"), false).unwrap();
        assert_eq!(renamed.level_cost, 39);
        assert_eq!(renamed.right_consumed, 0);
        assert_eq!(comp_varint(&renamed.stack.2, COMP_PRIOR_WORK), Some(63));
        assert_eq!(
            comp_get(&renamed.stack.2, COMP_CUSTOM_NAME),
            Some(nbt_string("Old Faithful").as_slice())
        );
        assert_eq!(
            anvil_result(&renamed.stack, None, Some("Old Faithful"), false),
            Err(AnvilError::InvalidInput)
        );
        let cleared = anvil_result(&renamed.stack, None, Some(" "), false).unwrap();
        assert_eq!(cleared.level_cost, 39);
        assert_eq!(comp_get(&cleared.stack.2, COMP_CUSTOM_NAME), None);
    }

    #[test]
    fn anvil_combines_durability_and_applies_enchantment_costs() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let mut left = enchanted_stack("diamond_sword", &[("sharpness", 3), ("unbreaking", 3)]);
        let mut right = enchanted_stack("diamond_sword", &[("sharpness", 3), ("unbreaking", 1)]);
        for (item, damage, prior) in [(&mut left, 80, 3), (&mut right, 90, 7)] {
            comp_set_varint(&mut item.2, COMP_MAX_DAMAGE, 100);
            comp_set_varint(&mut item.2, COMP_DAMAGE, damage);
            comp_set_varint(&mut item.2, COMP_PRIOR_WORK, prior);
        }
        let result = anvil_result(&left, Some(&right), None, false).unwrap();
        assert_eq!(result.right_consumed, 1);
        assert_eq!(result.level_cost, 3 + 7 + 2 + 4 + 3 * 2);
        assert_eq!(comp_varint(&result.stack.2, COMP_DAMAGE), Some(58));
        assert_eq!(comp_varint(&result.stack.2, COMP_PRIOR_WORK), Some(15));
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("sharpness").unwrap()),
            4
        );
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("unbreaking").unwrap()),
            3
        );

        let result = anvil_result(
            &result.stack,
            Some(&enchanted_stack("enchanted_book", &[("unbreaking", 3)])),
            None,
            true,
        )
        .unwrap();
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("unbreaking").unwrap()),
            3
        );
        assert_eq!(result.level_cost, 15 + 3);
    }

    #[test]
    fn anvil_rejects_conflicts_and_charges_each_conflicting_pair_in_a_partial_merge() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let sword = enchanted_stack("diamond_sword", &[("sharpness", 3)]);
        let smite = enchanted_stack("enchanted_book", &[("smite", 3)]);
        assert_eq!(
            anvil_result(&sword, Some(&smite), None, false),
            Err(AnvilError::InvalidInput)
        );

        let trident = enchanted_stack("trident", &[("loyalty", 3), ("channeling", 1)]);
        let book = enchanted_stack("enchanted_book", &[("riptide", 3), ("impaling", 2)]);
        let result = anvil_result(&trident, Some(&book), None, false).unwrap();
        assert_eq!(result.level_cost, 2 + 2 * 2);
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("riptide").unwrap()),
            0
        );
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("impaling").unwrap()),
            2
        );
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("loyalty").unwrap()),
            3
        );
        assert_eq!(
            enchant_level(&result.stack.2, enchant_id("channeling").unwrap()),
            1
        );

        for (left, right) in [
            ("sharpness", "smite"),
            ("sharpness", "bane_of_arthropods"),
            ("protection", "blast_protection"),
            ("protection", "fire_protection"),
            ("protection", "projectile_protection"),
            ("infinity", "mending"),
            ("silk_touch", "fortune"),
            ("depth_strider", "frost_walker"),
            ("multishot", "piercing"),
            ("loyalty", "riptide"),
            ("channeling", "riptide"),
        ] {
            let (left, right) = (enchant_id(left).unwrap(), enchant_id(right).unwrap());
            assert!(player_enchantments_conflict(left, right));
            assert!(player_enchantments_conflict(right, left));
        }
        assert!(!player_enchantments_conflict(
            enchant_id("loyalty").unwrap(),
            enchant_id("channeling").unwrap()
        ));
    }

    fn drinkable(kind: PotionKind) -> BrewingPotion {
        BrewingPotion {
            kind,
            form: PotionForm::Drinkable,
        }
    }

    #[test]
    fn brewing_uses_400_ticks_and_one_charge_for_all_three_bottles() {
        use BrewingIngredient::*;
        use PotionKind::*;
        let mut stand = BrewingStand {
            bottles: [
                Some(drinkable(Water)),
                Some(drinkable(Weakness)),
                Some(drinkable(Water)),
            ],
            ingredient: Some((NetherWart, 20)),
            blaze_powder: 1,
            ..BrewingStand::default()
        };

        for charge in 1..=20 {
            assert_eq!(stand.tick(), BrewingTick::Started);
            assert_eq!(stand.fuel, 20 - charge);
            assert_eq!(stand.blaze_powder, 0);
            assert_eq!(stand.brew_time, 400);
            let before = stand.bottles;
            for _ in 0..399 {
                assert_eq!(stand.tick(), BrewingTick::Idle);
            }
            assert_eq!(stand.brew_time, 1);
            assert_eq!(stand.bottles, before);
            assert_eq!(
                stand.tick(),
                BrewingTick::Completed {
                    ejected_glass_bottle: false
                }
            );
            assert_eq!(
                stand.ingredient,
                (charge < 20).then_some((NetherWart, 20 - charge))
            );
            assert_eq!(
                stand.bottles,
                [
                    Some(drinkable(Awkward)),
                    Some(drinkable(Weakness)),
                    Some(drinkable(Awkward))
                ]
            );
            stand.bottles = before;
        }
        stand.ingredient = Some((NetherWart, 1));
        assert_eq!(stand.tick(), BrewingTick::Idle);
        assert_eq!(stand.brew_time, 0);
        assert_eq!(stand.ingredient, Some((NetherWart, 1)));
    }

    #[test]
    fn brewing_cancel_spends_the_charge_and_dragon_breath_returns_a_bottle() {
        use BrewingIngredient::*;
        let splash = BrewingPotion {
            form: PotionForm::Splash,
            kind: PotionKind::Water,
        };
        let mut stand = BrewingStand {
            bottles: [Some(splash), None, None],
            ingredient: Some((NetherWart, 1)),
            blaze_powder: 1,
            ..BrewingStand::default()
        };
        assert_eq!(stand.tick(), BrewingTick::Started);
        stand.ingredient = Some((DragonBreath, 1));
        assert_eq!(stand.tick(), BrewingTick::Cancelled);
        assert_eq!(stand.fuel, 19);
        assert_eq!(stand.bottles[0], Some(splash));
        assert_eq!(stand.tick(), BrewingTick::Started);
        assert_eq!(stand.fuel, 18);
        for _ in 0..399 {
            assert_eq!(stand.tick(), BrewingTick::Idle);
        }
        assert_eq!(
            stand.tick(),
            BrewingTick::Completed {
                ejected_glass_bottle: false
            }
        );
        assert_eq!(stand.ingredient, Some((GlassBottle, 1)));
        assert_eq!(
            stand.bottles[0],
            Some(BrewingPotion {
                form: PotionForm::Lingering,
                ..splash
            })
        );

        stand.bottles[0] = Some(splash);
        stand.ingredient = Some((DragonBreath, 2));
        assert_eq!(stand.tick(), BrewingTick::Started);
        for _ in 0..399 {
            assert_eq!(stand.tick(), BrewingTick::Idle);
        }
        assert_eq!(
            stand.tick(),
            BrewingTick::Completed {
                ejected_glass_bottle: true
            }
        );
        assert_eq!(stand.ingredient, Some((DragonBreath, 1)));
    }

    #[test]
    fn brewing_supports_base_recipes_variants_and_corruptions() {
        use BrewingIngredient::*;
        use PotionKind::*;
        for (input, reagent, output) in [
            (Water, NetherWart, Awkward),
            (Water, Redstone, Mundane),
            (Water, GlowstoneDust, Thick),
            (Water, BlazePowder, Mundane),
            (Water, FermentedSpiderEye, Weakness),
            (Awkward, GoldenCarrot, NightVision),
            (Awkward, RabbitFoot, Leaping),
            (Awkward, MagmaCream, FireResistance),
            (Awkward, Sugar, Swiftness),
            (Awkward, TurtleHelmet, TurtleMaster),
            (Awkward, Pufferfish, WaterBreathing),
            (Awkward, GlisteringMelonSlice, Healing),
            (Awkward, SpiderEye, Poison),
            (Awkward, GhastTear, Regeneration),
            (Awkward, BlazePowder, Strength),
            (Awkward, PhantomMembrane, SlowFalling),
            (Awkward, BreezeRod, WindCharged),
            (Awkward, SlimeBlock, Oozing),
            (Awkward, Stone, Infested),
            (Awkward, Cobweb, Weaving),
            (Swiftness, Redstone, LongSwiftness),
            (Swiftness, GlowstoneDust, StrongSwiftness),
            (NightVision, FermentedSpiderEye, Invisibility),
            (LongNightVision, FermentedSpiderEye, LongInvisibility),
            (Leaping, FermentedSpiderEye, Slowness),
            (Swiftness, FermentedSpiderEye, Slowness),
            (LongSwiftness, FermentedSpiderEye, LongSlowness),
            (LongLeaping, FermentedSpiderEye, LongSlowness),
            (Healing, FermentedSpiderEye, Harming),
            (Poison, FermentedSpiderEye, Harming),
            (LongPoison, FermentedSpiderEye, Harming),
            (StrongHealing, FermentedSpiderEye, StrongHarming),
            (StrongPoison, FermentedSpiderEye, StrongHarming),
            (Slowness, GlowstoneDust, StrongSlowness),
        ] {
            assert_eq!(
                brew_potion(drinkable(input), reagent),
                Some(drinkable(output)),
                "{input:?} + {reagent:?}"
            );
        }

        let swift = drinkable(Swiftness);
        let long = brew_potion(swift, Redstone).unwrap();
        let splash = brew_potion(long, Gunpowder).unwrap();
        assert_eq!(
            splash,
            BrewingPotion {
                kind: LongSwiftness,
                form: PotionForm::Splash
            }
        );
        assert_eq!(
            brew_potion(splash, DragonBreath),
            Some(BrewingPotion {
                form: PotionForm::Lingering,
                ..splash
            })
        );
        assert_eq!(brew_potion(swift, DragonBreath), None);
        assert_eq!(brew_potion(long, GlowstoneDust), None);
        assert_eq!(brew_potion(drinkable(StrongSwiftness), Redstone), None);
        assert_eq!(
            brew_potion(drinkable(StrongSwiftness), FermentedSpiderEye),
            None
        );
        assert_eq!(brew_potion(drinkable(Water), TurtleHelmet), None);
        assert_eq!(
            brew_potion(drinkable(Luck), Gunpowder),
            Some(BrewingPotion {
                kind: Luck,
                form: PotionForm::Splash
            })
        );
    }

    #[test]
    fn smithing_upgrades_every_diamond_tool_and_armor_piece_with_components() {
        let template = stack("netherite_upgrade_smithing_template", 1);
        let ingot = stack("netherite_ingot", 1);
        for kind in [
            "sword",
            "pickaxe",
            "axe",
            "shovel",
            "hoe",
            "helmet",
            "chestplate",
            "leggings",
            "boots",
        ] {
            let mut base = enchanted_stack(&format!("diamond_{kind}"), &[("unbreaking", 3)]);
            comp_set_varint(&mut base.2, COMP_DAMAGE, 271);
            comp_set(&mut base.2, COMP_CUSTOM_NAME, nbt_string("Treasure"));
            let result = smithing_result(&template, &base, &ingot).unwrap();
            assert_eq!(
                item_to_name(result.0),
                Some(format!("netherite_{kind}").as_str())
            );
            assert_eq!(result.1, 1);
            assert_eq!(result.2, base.2);
        }
        assert_eq!(
            smithing_result(&template, &stack("iron_sword", 1), &ingot),
            None
        );
        assert_eq!(
            smithing_result(&template, &stack("diamond_sword", 1), &stack("diamond", 1)),
            None
        );
    }

    #[test]
    fn smithing_validates_trims_and_preserves_existing_components() {
        let template = stack("bolt_armor_trim_smithing_template", 1);
        let material = stack("amethyst_shard", 1);
        let mut armor = enchanted_stack("turtle_helmet", &[("respiration", 3)]);
        comp_set_varint(&mut armor.2, COMP_DAMAGE, 20);
        let result = smithing_result(&template, &armor, &material).unwrap();
        assert_eq!(result.0, armor.0);
        assert_eq!(
            comp_get(&result.2, COMP_ARMOR_TRIM),
            Some([1, 1, 1].as_slice())
        );
        assert_eq!(&result.2[..armor.2.len()], armor.2.as_slice());
        assert_eq!(smithing_result(&template, &result, &material), None);
        let gold = smithing_result(&template, &result, &stack("gold_ingot", 1)).unwrap();
        assert_eq!(
            comp_get(&gold.2, COMP_ARMOR_TRIM),
            Some([5, 1, 1].as_slice())
        );
        assert_eq!(
            smithing_result(&template, &stack("diamond_sword", 1), &material),
            None
        );
        assert_eq!(
            smithing_result(&template, &armor, &stack("lapis_block", 1)),
            None
        );
    }

    #[test]
    fn xp_cost_matches_all_levels_through_35() {
        let expected = [
            7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31, 33, 35, 37, 42, 47, 52, 57, 62, 67,
            72, 77, 82, 87, 92, 97, 102, 107, 112, 121, 130, 139, 148, 157,
        ];
        assert_eq!(
            std::array::from_fn(|level| xp_needed_for_next_level(level as i32)),
            expected
        );
        for (level, total) in [(30, 1395), (31, 1507), (32, 1628)] {
            assert_eq!(xp_points_for_level(level), total);
            assert_eq!(xp_level(total), (level, 0.0));
        }
    }

    #[test]
    fn xp_curve_total_xp_closed_form_matches_iterative_through_100000() {
        fn iterative_cost(level: i32) -> i64 {
            let level = i64::from(level);
            match level {
                30.. => 112 + (level - 30) * 9,
                15..=29 => 37 + (level - 15) * 5,
                _ => 7 + level * 2,
            }
        }

        let mut iterative_total = 0i64;
        for level in 0..=100_000 {
            assert_eq!(total_xp_for_level(level), iterative_total, "level {level}");
            assert_eq!(xp_points_for_level(level), iterative_total, "level {level}");
            assert_eq!(xp_for_next_level(level), iterative_cost(level), "level {level}");
            iterative_total += iterative_cost(level);
        }
    }

    #[test]
    fn xp_set_levels_preserves_progress_and_total_experience() {
        let mut xp = PlayerXpState {
            level: 20,
            progress: 0.75,
            total_experience: 1300,
        };
        xp.set(31, ExperienceUnit::Levels).unwrap();
        assert_eq!(
            xp,
            PlayerXpState {
                level: 31,
                progress: 0.75,
                total_experience: 1300
            }
        );
        assert_eq!(xp.query_experience_levels(), 31);
        assert_eq!(xp.query_experience_points(), 90);
        xp.set(0, ExperienceUnit::Levels).unwrap();
        assert_eq!(
            (xp.level, xp.progress, xp.total_experience),
            (0, 0.75, 1300)
        );
        assert_eq!(
            xp.set(-10, ExperienceUnit::Levels),
            Err(ExperienceSetError::NegativeAmount)
        );
        assert_eq!(
            (xp.level, xp.progress, xp.total_experience),
            (0, 0.75, 1300)
        );
    }

    #[test]
    fn xp_set_points_rejects_out_of_bar_values_without_mutation() {
        let mut xp = PlayerXpState {
            level: 30,
            progress: 0.5,
            total_experience: 1395,
        };
        assert_eq!(
            xp.set(113, ExperienceUnit::Points),
            Err(ExperienceSetError::PointsOutOfRange)
        );
        // 1.21.1 ExperienceCommand also rejects exactly the next-level cost.
        assert_eq!(
            xp.set(112, ExperienceUnit::Points),
            Err(ExperienceSetError::PointsOutOfRange)
        );
        assert_eq!(
            xp.set(-1, ExperienceUnit::Points),
            Err(ExperienceSetError::NegativeAmount)
        );
        assert_eq!(
            xp,
            PlayerXpState {
                level: 30,
                progress: 0.5,
                total_experience: 1395
            }
        );
        assert_eq!(xp.set(111, ExperienceUnit::Points), Ok(()));
        assert_eq!(xp.progress, 111.0 / 112.0);
        assert_eq!(xp.query_experience_points(), 111);
        assert_eq!(xp.total_experience, 1395);
        xp.set(0, ExperienceUnit::Levels).unwrap();
        xp.set(6, ExperienceUnit::Points).unwrap();
        assert_eq!(xp.query_experience_points(), 6);
        assert_eq!(xp.progress, 6.0 / 7.0);
    }

    #[test]
    fn xp_add_crosses_30_31_bar_and_handles_negative_underflow() {
        let mut xp = PlayerXpState {
            level: 30,
            progress: 0.5,
            total_experience: 1500,
        };
        xp.give_experience_points(56);
        assert_eq!(
            (xp.level, xp.progress, xp.total_experience),
            (31, 0.0, 1556)
        );
        xp.give_experience_points(121);
        assert_eq!(
            (xp.level, xp.progress, xp.total_experience),
            (32, 0.0, 1677)
        );
        xp.give_experience_points(-122);
        assert_eq!(xp.level, 30);
        let expected_progress = 111.0 / 112.0;
        assert!((xp.progress - expected_progress).abs() < 1e-6);
        xp.give_experience_levels(1);
        assert_eq!(xp.level, 31);
        assert!((xp.progress - expected_progress).abs() < 1e-6);
        xp.give_experience_levels(-2);
        assert_eq!(xp.level, 29);
        assert!((xp.progress - expected_progress).abs() < 1e-6);
        xp.give_experience_levels(-29);
        assert_eq!(xp.level, 0);
        assert!((xp.progress - expected_progress).abs() < 1e-6);
        xp.give_experience_levels(-1);
        assert_eq!((xp.level, xp.progress, xp.total_experience), (0, 0.0, 0));

        xp.give_experience_points(7);
        assert_eq!((xp.level, xp.progress, xp.total_experience), (1, 0.0, 7));
        xp.give_experience_points(-500);
        assert_eq!((xp.level, xp.progress, xp.total_experience), (0, 0.0, 0));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn window_properties_encode_protocol_767_menu_slots() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let mut menu = EnchantmentMenu {
            item: stack("diamond_sword", 1),
            ..EnchantmentMenu::default()
        };
        menu.refresh_offers(12345, 15);
        let props = enchanting_window_properties(&menu);
        let offers = &menu.offers;
        assert_eq!(props.map(|p| p.property), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(props[0].value, 6);
        assert_eq!(props[1].value, 20);
        assert_eq!(props[2].value, 30);
        assert_eq!(props[3].encode(7), [7, 0, 3, 0x30, 0x39]);
        for slot in 0..3 {
            assert_eq!(props[4 + slot].value, offers[slot].clue.unwrap().0 as i16);
            assert_eq!(props[7 + slot].value, offers[slot].clue.unwrap().1 as i16);
        }
        menu.item = stack("dirt", 1);
        menu.refresh_offers(-1, 0);
        let props = enchanting_window_properties(&menu);
        assert_eq!(props[3].value, -1);
        assert_eq!(
            props[4..7].iter().map(|p| p.value).collect::<Vec<_>>(),
            [-1; 3]
        );
        assert_eq!(
            props[7..10].iter().map(|p| p.value).collect::<Vec<_>>(),
            [-1; 3]
        );

        let mut stand = BrewingStand {
            brew_time: 400,
            fuel: 20,
            ..BrewingStand::default()
        };
        assert_eq!(
            brewing_window_properties(&stand),
            [
                WindowPropertyUpdate {
                    property: 0,
                    value: 400
                },
                WindowPropertyUpdate {
                    property: 1,
                    value: 20
                }
            ]
        );
        stand.brew_time = 600;
        stand.fuel = 100;
        assert_eq!(brewing_window_properties(&stand)[0].value, 600);
        assert_eq!(brewing_window_properties(&stand)[1].value, 100);
        assert_eq!(
            brewing_window_properties(&BrewingStand::default())[0].encode(4),
            [4, 0, 0, 0, 0]
        );
        assert_eq!(
            anvil_window_properties(39),
            [WindowPropertyUpdate {
                property: 0,
                value: 39
            }]
        );
        assert_eq!(anvil_window_properties(40)[0].encode(9), [9, 0, 0, 0, 40]);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn anvil_take_checks_costs_and_damage_chance() {
        let repair = || {
            let mut left = stack("diamond_sword", 1);
            comp_set_varint(&mut left.2, COMP_DAMAGE, 100);
            AnvilMenu {
                left,
                right: stack("diamond", 2),
                ..AnvilMenu::default()
            }
        };
        let mut menu = repair();
        let mut xp = experience(0);
        assert!(menu
            .take_result(
                "Diamond Sword",
                &mut xp,
                false,
                |_| true,
                || panic!("unaffordable")
            )
            .is_none());
        xp.level = 10;
        assert!(menu
            .take_result(
                "Diamond Sword",
                &mut xp,
                false,
                |_| false,
                || panic!("destination full")
            )
            .is_none());
        assert!(menu
            .take_result("Diamond Sword", &mut xp, false, |_| true, || Some(f32::NAN))
            .is_none());
        assert_eq!(xp, experience(10));
        assert_eq!(menu.right, stack("diamond", 2));

        let preview = menu.result("Diamond Sword", false).unwrap();
        let taken = menu
            .take_result("Diamond Sword", &mut xp, false, |_| true, || Some(0.1199))
            .unwrap();
        assert_eq!(taken.output, preview.stack);
        assert_eq!(menu.right, stack("diamond", 1));
        assert_eq!(xp, experience(9));
        assert!(taken.damage_anvil);
        assert!(
            !repair()
                .take_result("Diamond Sword", &mut xp, false, |_| true, || Some(0.12))
                .unwrap()
                .damage_anvil
        );

        let mut menu = repair();
        comp_set_varint(&mut menu.left.2, COMP_PRIOR_WORK, 39);
        xp.level = 40;
        assert_eq!(
            menu.result("Diamond Sword", false),
            Err(AnvilError::TooExpensive(40))
        );
        // The window property keeps the refused cost (vanilla leaves the output
        // slot empty and reports `cost >= 40` so the client draws
        // "Too Expensive!"), while `result` stays an error.
        let (cost, refused) = menu.result_with_cost("Diamond Sword", false);
        assert_eq!(cost, 40);
        assert_eq!(refused, Err(AnvilError::TooExpensive(40)));
        assert_eq!(anvil_window_properties(cost)[0].value, 40);
        // A refused preview reports no spurious cost when the inputs are empty.
        assert_eq!(
            anvil_result_with_cost(&Stack::default(), None, None, false),
            (0, Err(AnvilError::InvalidInput))
        );
        assert!(menu
            .take_result(
                "Diamond Sword",
                &mut xp,
                false,
                |_| true,
                || panic!("too expensive")
            )
            .is_none());
        xp.level = 0;
        let taken = menu
            .take_result(
                "Diamond Sword",
                &mut xp,
                true,
                |_| true,
                || panic!("creative"),
            )
            .unwrap();
        assert_eq!(xp, experience(0));
        assert!(!taken.damage_anvil);
        assert!(menu
            .take_result("Diamond Sword", &mut xp, true, |_| true, || None)
            .is_none());
    }

    #[test]
    fn smithing_take_preserves_components_and_supports_trims() {
        let mut menu = SmithingMenu {
            template: stack("netherite_upgrade_smithing_template", 4),
            base: enchanted_stack("diamond_sword", &[("sharpness", 3)]),
            addition: stack("netherite_ingot", 9),
        };
        comp_set_varint(&mut menu.base.2, COMP_DAMAGE, 40);
        let components = menu.base.2.clone();
        let result = menu.take_result(|_| true).unwrap();
        assert_eq!(item_to_name(result.0), Some("netherite_sword"));
        assert_eq!(result.1, 1);
        assert_eq!(result.2, components);
        assert_eq!((menu.template.1, menu.base.1, menu.addition.1), (3, 0, 8));
        menu.template.1 = 0;
        menu.base = stack("diamond_sword", 1);
        assert_eq!(menu.take_result(|_| true), None);

        let mut trim = SmithingMenu {
            template: stack("bolt_armor_trim_smithing_template", 1),
            base: stack("iron_chestplate", 1),
            addition: stack("amethyst_shard", 1),
        };
        let result = trim.take_result(|_| true).unwrap();
        assert_eq!(
            comp_get(&result.2, COMP_ARMOR_TRIM),
            Some([1, 1, 1].as_slice())
        );
    }

    #[test]
    fn xp_set_points_checks_the_current_level_and_only_changes_progress() {
        for level in [0, 14, 15, 29, 30, 1_000_000] {
            let mut xp = PlayerXpState {
                level,
                progress: 0.25,
                total_experience: 726,
            };
            let needed = xp_needed_for_next_level(level) as i32;
            xp.set(30, ExperienceUnit::Levels).unwrap();
            assert_eq!(
                (xp.level, xp.progress, xp.total_experience),
                (30, 0.25, 726)
            );
            xp.set(level, ExperienceUnit::Levels).unwrap();
            let original = xp;
            assert_eq!(
                xp.set(needed, ExperienceUnit::Points),
                Err(ExperienceSetError::PointsOutOfRange)
            );
            assert_eq!(
                xp.set(-1, ExperienceUnit::Points),
                Err(ExperienceSetError::NegativeAmount)
            );
            assert_eq!(xp, original);
            xp.set(needed - 1, ExperienceUnit::Points).unwrap();
            assert_eq!(xp.progress, (needed - 1) as f32 / needed as f32);
            xp.set(0, ExperienceUnit::Points).unwrap();
            assert_eq!(
                xp,
                PlayerXpState {
                    progress: 0.0,
                    ..original
                }
            );
        }

        let mut xp = PlayerXpState {
            level: 300_000_000,
            progress: 0.5,
            total_experience: 7,
        };
        assert_eq!(
            xp.set(0, ExperienceUnit::Points),
            Err(ExperienceSetError::PointsOutOfRange)
        );
        assert_eq!(xp.progress, 0.5);
    }

    #[test]
    fn hunger_consumes_one_exhaustion_chunk_with_saturation_first() {
        let mut food = FoodData {
            exhaustion: 4.0,
            saturation: 0.5,
            ..FoodData::default()
        };
        let health = 20.0;
        food.tick(health, 20.0, HungerDifficulty::Normal, true);
        assert_eq!(
            (food.exhaustion, food.saturation, food.food_level),
            (4.0, 0.5, 20)
        );
        food.add_exhaustion(5.0);
        food.tick(health, 20.0, HungerDifficulty::Normal, true);
        assert_eq!(
            (food.exhaustion, food.saturation, food.food_level),
            (5.0, 0.0, 20)
        );
        food.tick(health, 20.0, HungerDifficulty::Normal, true);
        assert_eq!(
            (food.exhaustion, food.food_level, food.last_food_level),
            (1.0, 19, 20)
        );

        food.add_exhaustion(100.0);
        assert_eq!(food.exhaustion, 40.0);
        food.tick(health, 20.0, HungerDifficulty::Peaceful, true);
        assert_eq!(
            (food.exhaustion, food.food_level, food.last_food_level),
            (36.0, 19, 19)
        );
    }

    #[test]
    fn hunger_regenerates_at_ten_or_eighty_ticks_and_adds_exhaustion() {
        let mut rapid = FoodData {
            saturation: 3.0,
            ..FoodData::default()
        };
        let mut standard = FoodData {
            food_level: 18,
            saturation: 0.0,
            ..FoodData::default()
        };
        for _ in 0..9 {
            assert_eq!(
                rapid.tick(10.0, 20.0, HungerDifficulty::Normal, true),
                FoodTick::None
            );
        }
        assert_eq!(
            rapid.tick(10.0, 20.0, HungerDifficulty::Normal, true),
            FoodTick::Heal(0.5)
        );
        assert_eq!((rapid.exhaustion, rapid.saturation), (3.0, 3.0));

        for _ in 0..79 {
            assert_eq!(
                standard.tick(10.5, 20.0, HungerDifficulty::Easy, true),
                FoodTick::None
            );
        }
        assert_eq!(
            standard.tick(10.5, 20.0, HungerDifficulty::Easy, false),
            FoodTick::None
        );
        assert_eq!(standard.tick_timer, 0);
        for _ in 0..79 {
            assert_eq!(
                standard.tick(10.5, 20.0, HungerDifficulty::Easy, true),
                FoodTick::None
            );
        }
        assert_eq!(
            standard.tick(10.5, 20.0, HungerDifficulty::Easy, true),
            FoodTick::Heal(1.0)
        );
        assert_eq!(standard.exhaustion, 6.0);

        let mut shared = FoodData {
            food_level: 18,
            ..FoodData::default()
        };
        for _ in 0..9 {
            assert_eq!(
                shared.tick(11.5, 20.0, HungerDifficulty::Normal, true),
                FoodTick::None
            );
        }
        shared.food_level = 20;
        shared.saturation = 8.0;
        assert_eq!(
            shared.tick(11.5, 20.0, HungerDifficulty::Normal, true),
            FoodTick::Heal(1.0)
        );
        assert_eq!(shared.exhaustion, 6.0);
    }

    #[test]
    fn hunger_uses_post_exhaustion_saturation_and_requests_unclipped_healing() {
        let mut food = FoodData {
            saturation: 4.0,
            exhaustion: 4.5,
            tick_timer: 9,
            ..FoodData::default()
        };
        assert_eq!(
            food.tick(19.75, 20.0, HungerDifficulty::Peaceful, true),
            FoodTick::Heal(0.5)
        );
        assert_eq!(
            (food.exhaustion, food.saturation, food.food_level),
            (3.5, 3.0, 20)
        );

        food.tick_timer = 9;
        assert_eq!(
            food.tick(20.0, 20.0, HungerDifficulty::Normal, true),
            FoodTick::None
        );
        assert_eq!(food.tick_timer, 0);
    }

    #[test]
    fn hunger_starves_every_eighty_ticks_with_difficulty_limits() {
        for (difficulty, health, blocked) in [
            (HungerDifficulty::Peaceful, 10.25, Some(10.0)),
            (HungerDifficulty::Easy, 10.25, Some(10.0)),
            (HungerDifficulty::Normal, 1.25, Some(1.0)),
            (HungerDifficulty::Hard, 1.0, None),
        ] {
            let mut food = FoodData {
                food_level: 1,
                saturation: 0.0,
                exhaustion: 5.0,
                ..FoodData::default()
            };
            // Exhaustion can start the starvation timer on this same tick.
            if difficulty == HungerDifficulty::Peaceful {
                food.food_level = 0;
            }
            for _ in 0..79 {
                assert_eq!(food.tick(health, 20.0, difficulty, false), FoodTick::None);
            }
            assert_eq!(food.food_level, 0);
            assert_eq!(food.tick(health, 20.0, difficulty, false), FoodTick::Starve);
            assert_eq!(food.tick_timer, 0);
            if let Some(health) = blocked {
                food.tick_timer = 79;
                assert_eq!(food.tick(health, 20.0, difficulty, true), FoodTick::None);
                assert_eq!(food.tick_timer, 0);
            }
        }
    }

    fn experience(level: i32) -> PlayerXpState {
        PlayerXpState {
            level,
            progress: 0.5,
            total_experience: 42,
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn enchanting_menu_uses_displayed_offer_and_charges_the_selected_price() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let mut menu = EnchantmentMenu {
            item: stack("diamond_sword", 1),
            lapis: stack("lapis_lazuli", 2),
            ..EnchantmentMenu::default()
        };
        let mut seed = 12345;
        let mut rng = generation_math::Lcg::new(12345);
        let rng_before = rng.state48();
        menu.refresh_offers(seed, 15);
        let mut xp = experience(menu.offers[2].required_level);
        let before = xp;
        let selected = menu.offers[2].enchantments.clone();
        for invalid in [-1, 3, 2] {
            assert_eq!(
                menu.click_button(invalid, &mut xp, &mut seed, false, &mut rng),
                EnchantingClick::Rejected
            );
        }
        assert_eq!((xp, seed, rng.state48()), (before, 12345, rng_before));

        assert!(menu.item.2.is_empty());
        menu.lapis = stack("redstone", 4);
        assert_eq!(
            menu.click_button(2, &mut xp, &mut seed, false, &mut rng),
            EnchantingClick::Rejected
        );
        menu.lapis = stack("lapis_lazuli", 4);
        xp.level -= 1;
        assert_eq!(
            menu.click_button(2, &mut xp, &mut seed, false, &mut rng),
            EnchantingClick::Rejected
        );
        xp.level += 1;
        assert_eq!(
            menu.click_button(2, &mut xp, &mut seed, false, &mut rng),
            EnchantingClick::Enchanted
        );
        assert_eq!(xp.level, before.level - 3);
        assert_eq!((xp.progress, xp.total_experience), (0.5, 42));
        assert_eq!(seed, 1_553_932_502);
        assert_eq!(menu.lapis, stack("lapis_lazuli", 1));
        assert_eq!(enchantments_get(&menu.item.2), selected);
        assert_eq!(menu.enchantment_seed, seed);
        assert_eq!(
            menu.click_button(0, &mut xp, &mut seed, false, &mut rng),
            EnchantingClick::Rejected
        );
        assert!(menu.offers.iter().all(|offer| offer.required_level == 0));
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn enchanting_menu_creative_uses_no_lapis_and_resets_xp_below_the_price() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let mut menu = EnchantmentMenu {
            item: stack("book", 1),
            ..EnchantmentMenu::default()
        };
        let mut xp = experience(0);
        let mut seed = 12345;
        let mut rng = generation_math::Lcg::new(5678);
        menu.refresh_offers(seed, 15);
        assert_eq!(
            menu.click_button(1, &mut xp, &mut seed, true, &mut rng),
            EnchantingClick::Enchanted
        );
        assert_eq!(
            xp,
            PlayerXpState {
                level: 0,
                progress: 0.0,
                total_experience: 0
            }
        );
        assert_eq!(item_to_name(menu.item.0), Some("enchanted_book"));
        assert_eq!(menu.lapis, Stack::default());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn enchanting_menu_converts_a_book_and_preserves_its_custom_name() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");for slot in 0..2 {
            let mut menu = EnchantmentMenu {
                item: stack("book", 1),
                lapis: stack("lapis_lazuli", 3),
                ..EnchantmentMenu::default()
            };
            let name = nbt_string("Field Notes");
            comp_set(&mut menu.item.2, COMP_CUSTOM_NAME, name.clone());
            let mut xp = experience(30);
            let mut seed = 12345;
            let mut rng = generation_math::Lcg::new(12345);
            menu.refresh_offers(seed, 15);
            assert_eq!(
                menu.click_button(slot, &mut xp, &mut seed, false, &mut rng),
                EnchantingClick::Enchanted
            );
            assert_eq!(xp.level, 29 - slot);
            assert_eq!(menu.lapis.1, 2 - slot as u8);
            assert_eq!(item_to_name(menu.item.0), Some("enchanted_book"));
            assert!(comp_get(&menu.item.2, COMP_STORED_ENCHANTMENTS).is_some());
            assert_eq!(
                comp_get(&menu.item.2, COMP_CUSTOM_NAME),
                Some(name.as_slice())
            );
        }
    }

    #[test]
    fn enchanting_menu_accepts_an_empty_roll_without_spending_or_advancing_rng() {
        let mut menu = EnchantmentMenu {
            item: stack("dirt", 1),
            ..EnchantmentMenu::default()
        };
        menu.offers[0].required_level = 1;
        let mut xp = experience(30);
        let mut seed = 12345;
        let mut rng = generation_math::Lcg::new(5678);
        let before = rng.state48();
        assert_eq!(
            menu.click_button(0, &mut xp, &mut seed, true, &mut rng),
            EnchantingClick::Accepted
        );
        assert_eq!(xp, experience(30));
        assert_eq!((seed, rng.state48()), (12345, before));
        assert_eq!(menu.item, stack("dirt", 1));
    }

    #[test]
    fn anvil_menu_filters_rename_and_preserves_the_prior_work_of_rename_only() {
        let mut menu = AnvilMenu {
            left: stack("diamond_sword", 1),
            ..AnvilMenu::default()
        };
        comp_set_varint(&mut menu.left.2, COMP_PRIOR_WORK, 63);

        assert!(menu.rename("Diamond Sword"));
        assert_eq!(
            menu.result("Diamond Sword", false),
            Err(AnvilError::InvalidInput)
        );
        assert!(menu.rename(&format!("R{}", "🗡".repeat(24))));
        assert!(!menu.rename(&format!("R{}", "🗡".repeat(25))));
        assert!(menu.rename("N§a\nme\u{7f}"));
        assert!(!menu.rename("Name"));

        let result = menu.result("Diamond Sword", false).unwrap();
        assert_eq!(result.level_cost, 39);
        assert_eq!(comp_varint(&result.stack.2, COMP_PRIOR_WORK), Some(63));
        assert_eq!(
            comp_get(&result.stack.2, COMP_CUSTOM_NAME),
            Some(nbt_string("Name").as_slice())
        );
        let mut xp = experience(38);
        assert!(menu
            .take_result("Diamond Sword", &mut xp, false, |_| true, || None)
            .is_none());
        xp.level = 39;
        assert!(menu
            .take_result("Diamond Sword", &mut xp, false, |_| false, || None)
            .is_none());
        assert_eq!(xp.level, 39);
        assert_eq!(
            menu.take_result("Diamond Sword", &mut xp, false, |_| true, || None),
            Some(AnvilTakeResult {
                output: result.stack,
                damage_anvil: false
            })
        );
        assert_eq!(xp.level, 0);
        assert_eq!((xp.progress, xp.total_experience), (0.5, 42));
        assert!(menu
            .take_result("Diamond Sword", &mut xp, false, |_| true, || None)
            .is_none());
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn anvil_menu_takes_only_material_used_and_advances_the_repair_cost() {
        let mut menu = AnvilMenu {
            left: stack("diamond_sword", 1),
            right: stack("diamond", 6),
            ..AnvilMenu::default()
        };
        comp_set_varint(&mut menu.left.2, COMP_DAMAGE, 600);
        comp_set_varint(&mut menu.left.2, COMP_PRIOR_WORK, 3);
        comp_set(&mut menu.left.2, COMP_CUSTOM_NAME, nbt_string("Old"));
        assert!(menu.rename("é"));
        let mut xp = experience(6);
        let result = menu
            .take_result("Old", &mut xp, false, |_| true, || None)
            .unwrap();
        assert_eq!(xp.level, 0);
        assert_eq!(menu.left, Stack::default());
        assert_eq!(menu.right, stack("diamond", 4));
        assert_eq!(comp_varint(&result.output.2, COMP_PRIOR_WORK), Some(7));
        assert_eq!(comp_get(&result.output.2, COMP_CUSTOM_NAME), None);
    }

    #[test]
    fn anvil_menu_does_not_add_prior_work_to_fresh_rename() {
        let mut menu = AnvilMenu {
            left: stack("diamond_sword", 1),
            ..AnvilMenu::default()
        };
        assert!(menu.rename("Field Sword"));
        let result = menu.result("Diamond Sword", false).unwrap();
        assert_eq!(result.level_cost, 1);
        assert_eq!(comp_get(&result.stack.2, COMP_PRIOR_WORK), None);
        comp_set_varint(&mut menu.left.2, COMP_PRIOR_WORK, 0);
        assert_eq!(menu.result("Diamond Sword", false).unwrap(), result);
    }

    #[test]
    fn smithing_menu_rechecks_three_inputs_and_consumes_one_each_on_take() {
        let mut menu = SmithingMenu {
            template: stack("netherite_upgrade_smithing_template", 2),
            base: stack("diamond_pickaxe", 1),
            addition: stack("netherite_ingot", 2),
        };
        comp_set_varint(&mut menu.base.2, COMP_DAMAGE, 100);
        let preview = menu.result().unwrap();
        assert_eq!(item_to_name(preview.0), Some("netherite_pickaxe"));
        assert_eq!(comp_varint(&preview.2, COMP_DAMAGE), Some(100));
        assert!(menu.take_result(|_| false).is_none());
        menu.addition = stack("diamond", 2);
        assert!(menu.take_result(|_| true).is_none());
        assert_eq!((menu.template.1, menu.base.1, menu.addition.1), (2, 1, 2));

        menu.addition = stack("netherite_ingot", 2);
        assert_eq!(menu.take_result(|_| true), Some(preview));
        assert_eq!((menu.template.1, menu.base.1, menu.addition.1), (1, 0, 1));
        assert!(menu.take_result(|_| true).is_none());
    }

    #[test]
    fn brewing_menu_enforces_bottle_limits_and_ingredient_and_fuel_roles() {
        let mut menu = BrewingMenu::default();
        let mut cursor = stack("glass_bottle", 3);
        assert!(!menu.click_slot(-1, 0, &mut cursor));
        assert!(!menu.click_slot(5, 0, &mut cursor));
        assert!(!menu.click_slot(3, 0, &mut cursor));
        assert!(menu.click_slot(0, 0, &mut cursor));
        assert_eq!(cursor.1, 2);
        assert!(!menu.click_slot(0, 0, &mut cursor));
        assert_eq!(menu.slots[0], stack("glass_bottle", 1));

        for (slot, bottle) in [(0, "potion"), (1, "splash_potion"), (2, "lingering_potion")] {
            cursor = stack(bottle, 1);
            assert!(menu.click_slot(slot, 1, &mut cursor));
            assert_eq!(menu.slots[slot as usize], stack(bottle, 1));
        }

        cursor = stack("breeze_rod", 4);
        assert!(!menu.click_slot(4, 0, &mut cursor));
        assert!(!menu.click_slot(0, 0, &mut cursor));
        assert!(menu.click_slot(3, 1, &mut cursor));
        assert_eq!(cursor.1, 3);
        cursor = stack("blaze_powder", 2);
        assert!(menu.click_slot(3, 0, &mut cursor));
        assert_eq!(cursor, stack("breeze_rod", 1));
        cursor = stack("blaze_powder", 4);
        assert!(menu.click_slot(4, 0, &mut cursor));
        assert_eq!(menu.slots[4], stack("blaze_powder", 4));
        assert_eq!(cursor, Stack::default());
        assert!(menu.click_slot(4, 1, &mut cursor));
        assert_eq!((cursor.1, menu.slots[4].1), (2, 2));

        menu.slots[3] = stack("glass_bottle", 1);
        cursor = stack("glass_bottle", 2);
        assert!(menu.click_slot(3, 0, &mut cursor));
        assert_eq!(cursor.1, 3);
        assert_eq!(menu.slots[3], Stack::default());

        // Vanilla pulls only what fits, even on a secondary click.
        menu.slots[3] = stack("glass_bottle", 4);
        cursor.1 = (stack_max_of(&cursor) - 1) as u8;
        assert!(menu.click_slot(3, 1, &mut cursor));
        assert_eq!(i64::from(cursor.1), stack_max_of(&cursor));
        assert_eq!(menu.slots[3], stack("glass_bottle", 3));
    }

    #[test]
    fn brewing_menu_merges_equal_components_and_respects_their_stack_limit() {
        let mut menu = BrewingMenu::default();
        let mut cursor = stack("blaze_powder", 3);
        comp_set_varint(&mut cursor.2, 1, 3);
        comp_set(&mut cursor.2, COMP_CUSTOM_NAME, nbt_string("Fuel"));
        menu.slots[4] = (cursor.0, 1, cursor.2.iter().rev().cloned().collect());
        assert!(menu.click_slot(4, 0, &mut cursor));
        assert_eq!((menu.slots[4].1, cursor.1), (3, 1));
        assert!(!menu.click_slot(4, 1, &mut cursor));
    }
}

/// P2 parity tests: advancement reward application and the live gamerule
/// accessors the player damage/regen/portal/spawn paths consult.
#[cfg(test)]
mod p2_parity_player_tests {
    use super::*;

    /// Restores gamerule atomics a test changed, on every exit path.
    struct Rules(Vec<(&'static str, i32)>);
    impl Rules {
        fn take(names: &[&'static str]) -> Self {
            Rules(
                names
                    .iter()
                    .map(|name| (*name, gamerule_atomic_value(name).unwrap_or(0)))
                    .collect(),
            )
        }
    }
    impl std::ops::Drop for Rules {
        fn drop(&mut self) {
            for (name, value) in self.0.drain(..) {
                gamerule_atomic_store(name, value);
            }
        }
    }

    /// Restores stored-only gamerule map entries a test changed.
    struct StoredRules(Vec<(&'static str, i32)>);
    impl StoredRules {
        fn take(names: &[&'static str]) -> Self {
            let map = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            StoredRules(
                names
                    .iter()
                    .map(|name| (*name, map.get(*name).copied().unwrap_or(0)))
                    .collect(),
            )
        }
        fn set(&self, name: &'static str, value: i32) {
            command_gamerules().lock().unwrap_or_else(|e| e.into_inner()).insert(name, value);
        }
    }
    impl std::ops::Drop for StoredRules {
        fn drop(&mut self) {
            let mut map = command_gamerules().lock().unwrap_or_else(|e| e.into_inner());
            for (name, value) in self.0.drain(..) {
                map.insert(name, value);
            }
        }
    }

    #[test]
    fn p2_parity_environmental_damage_rules_read_live_and_gate() {
        let _rules = Rules::take(&[
            "drowningDamage",
            "fallDamage",
            "fireDamage",
            "freezeDamage",
            "naturalRegeneration",
        ]);
        for (name, enabled) in [
            ("drowningDamage", drowning_damage_enabled as fn() -> bool),
            ("fallDamage", fall_damage_enabled as fn() -> bool),
            ("fireDamage", fire_damage_enabled as fn() -> bool),
            ("freezeDamage", freeze_damage_enabled as fn() -> bool),
            ("naturalRegeneration", natural_regeneration_enabled as fn() -> bool),
        ] {
            gamerule_atomic_store(name, 0);
            assert!(!enabled(), "{name}=false must disable the arm");
            gamerule_atomic_store(name, 1);
            assert!(enabled(), "{name}=true must enable the arm");
            gamerule_atomic_store(name, 1);
        }
        // A gated arm returns no damage at all when its rule is off.
        assert_eq!(eval_environmental_damage(false, 2.0), 0.0);
        assert_eq!(eval_environmental_damage(true, 2.0), 2.0);
    }

    #[test]
    fn p2_parity_natural_regeneration_gates_food_healing() {
        let _rules = Rules::take(&["naturalRegeneration"]);
        gamerule_atomic_store("naturalRegeneration", 0);
        let mut food = FoodData {
            food_level: 20,
            saturation: 5.0,
            ..FoodData::default()
        };
        for _ in 0..40 {
            assert_eq!(
                food.tick(10.0, 20.0, HungerDifficulty::Normal, natural_regeneration_enabled()),
                FoodTick::None,
                "naturalRegeneration=false must suppress saturated healing"
            );
        }
        gamerule_atomic_store("naturalRegeneration", 1);
        let mut healed = false;
        for _ in 0..40 {
            if food.tick(10.0, 20.0, HungerDifficulty::Normal, natural_regeneration_enabled())
                != FoodTick::None
            {
                healed = true;
                break;
            }
        }
        assert!(healed, "naturalRegeneration=true must restore saturated healing");
    }

    #[test]
    fn p2_parity_immediate_respawn_and_limited_crafting_rules() {
        let _rules = Rules::take(&["doImmediateRespawn"]);
        let _stored = StoredRules::take(&["doLimitedCrafting"]);
        gamerule_atomic_store("doImmediateRespawn", 1);
        assert!(do_immediate_respawn_enabled());
        gamerule_atomic_store("doImmediateRespawn", 0);
        assert!(!do_immediate_respawn_enabled());

        _stored.set("doLimitedCrafting", 1);
        assert!(do_limited_crafting_enabled());
        assert!(!eval_limited_crafting_allowed(true, false));
        assert!(eval_limited_crafting_allowed(true, true));
        _stored.set("doLimitedCrafting", 0);
        assert!(!do_limited_crafting_enabled());
        assert!(eval_limited_crafting_allowed(false, false));
        assert!(eval_limited_crafting_allowed(false, true));
    }

    #[test]
    fn p2_parity_portal_delays_and_spawn_radius_read_live() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let _stored = StoredRules::take(&[
            "playersNetherPortalDefaultDelay",
            "playersNetherPortalCreativeDelay",
            "spawnRadius",
        ]);
        _stored.set("playersNetherPortalDefaultDelay", 42);
        _stored.set("playersNetherPortalCreativeDelay", 3);
        _stored.set("spawnRadius", 7);
        assert_eq!(players_nether_portal_delay_ticks(false), 42);
        assert_eq!(players_nether_portal_delay_ticks(true), 3);
        assert_eq!(spawn_radius_blocks(), 7);
        for roll in 0..300u32 {
            for (dx, dz) in spawn_scatter_offsets(7, roll) {
                assert!((-7..=7).contains(&dx) && (-7..=7).contains(&dz));
            }
        }
        assert_eq!(
            spawn_scatter_offsets(0, u32::MAX).collect::<Vec<_>>(),
            vec![(0, 0)]
        );
    }

    #[test]
    fn p2_parity_announce_advancements_toggles_the_broadcast_rule() {
        let _rules = Rules::take(&["announceAdvancements"]);
        gamerule_atomic_store("announceAdvancements", 0);
        assert!(!announce_advancements_enabled());
        gamerule_atomic_store("announceAdvancements", 1);
        assert!(announce_advancements_enabled());
    }

    /// Install `body` as the raw datapack document for `id` and return an undo
    /// closure, mirroring what `/reload` publishes. The content revision is
    /// bumped on both edges so the parsed-table cache re-reads.
    #[cfg(megu_vanilla_data)]
    fn reward_install_loot_json(id: &str, body: &str) -> impl FnOnce() {
        let key = id.to_string();
        let previous = raw_loot_tables()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), body.to_string());
        CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        move || {
            CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
            let mut tables = raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner());
            match previous {
                Some(body) => {
                    tables.insert(key, body);
                }
                None => {
                    tables.remove(&key);
                }
            }
            CONTENT_REVISION.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// `AdvancementRewards.grant` rolls each `loot` entry as a whole table under
    /// `LootContextParamSets.ADVANCEMENT_REWARD`, then hands the stacks to the
    /// player. The bounded pool model this replaced could not express entry
    /// weights or component functions, so the reward's components never landed.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn advancement_reward_loot_rolls_the_table_through_the_shared_materializer() {
        let _guard = crate::world_guard();
        let (client, _rx) = crate::effect_tests::client_pair();
        let client = Arc::new(client);
        let emerald = name_to_item("emerald").expect("emerald");
        let undo = reward_install_loot_json(
            "p5f:advancement_reward",
            r#"{"pools":[{"rolls":1.0,"entries":[{"type":"minecraft:item","name":"minecraft:emerald","functions":[{"function":"minecraft:set_count","count":2.0},{"function":"minecraft:set_potion","id":"minecraft:water"}]}]}]}"#,
        );
        let before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        apply_advancement_rewards(
            &client,
            &AdvancementRewards {
                experience: 0,
                recipes: Vec::new(),
                loot: vec!["p5f:advancement_reward".to_string()],
                function: None,
            },
        );
        let gained: Vec<Drop> = drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .split_off(before);
        assert_eq!(gained.len(), 1, "one pool roll: {gained:?}");
        assert_eq!((gained[0].item, gained[0].cnt), (emerald, 2));
        assert!(
            comp_get(&gained[0].comps, COMP_POTION_CONTENTS).is_some(),
            "set_potion must reach the awarded stack through the shared materializer"
        );
        assert_eq!(gained[0].target, Some(client.uuid));
        drops().lock().unwrap_or_else(|e| e.into_inner()).truncate(before);
        undo();
    }

    #[test]
    fn p2_parity_advancement_rewards_spec_converts_and_unlocks_recipes() {
        let spec = AdvancementRewardSpec {
            experience: 100,
            recipes: &["minecraft:stone_pickaxe", "minecraft:stone_axe"],
            loot: &["minecraft:entities/pig"],
            function: Some("minecraft:test/reward_fn"),
        };
        let rewards = spec.to_rewards();
        assert_eq!(
            rewards,
            AdvancementRewards {
                experience: 100,
                recipes: vec![
                    "minecraft:stone_pickaxe".to_string(),
                    "minecraft:stone_axe".to_string()
                ],
                loot: vec!["minecraft:entities/pig".to_string()],
                function: Some("minecraft:test/reward_fn".to_string()),
            }
        );

        // The recipe arm applies the same book update `/recipe give` runs.
        let mut book = PlayerRecipeBook::new();
        let universe = vec!["minecraft:stone_pickaxe".to_string()];
        let outcome = exec_recipe_command(
            &mut book,
            RecipeCommandVerb::Give,
            &universe,
            "minecraft:stone_pickaxe",
        )
        .expect("known recipe gives");
        assert!(book.is_unlocked("minecraft:stone_pickaxe"));
        assert_eq!(outcome.changed, vec!["minecraft:stone_pickaxe".to_string()]);
        assert_eq!(outcome.packets.len(), 1);
        // Unknown ids in the table are skipped exactly like a filtered /recipe.
        assert!(
            exec_recipe_command(
                &mut book,
                RecipeCommandVerb::Give,
                &universe,
                "minecraft:stone_axe",
            )
            .is_none()
        );

        // The XP arm adds points through the vanilla curve.
        let mut xp = PlayerXpState {
            level: 0,
            progress: 0.0,
            total_experience: 0,
        };
        add_player_xp_points(&mut xp, rewards.experience).unwrap();
        assert_eq!(xp.total_experience, 100);
        assert!(xp.level > 0 || xp.progress > 0.0);
    }
}

#[cfg(test)]
mod p5e_parity_mining_tests {
    use super::*;

    #[cfg(megu_vanilla_data)]
    fn ctx<'a>(item: &'a str, block: &'a str) -> MiningSpeedContext<'a> {
        MiningSpeedContext {
            held_item: item,
            block,
            efficiency_level: 0,
            haste_amplifier: None,
            conduit_power_amplifier: None,
            mining_fatigue_amplifier: None,
            submerged_in_water: false,
            has_aqua_affinity: false,
            on_ground: true,
        }
    }

    /// The tier speeds come from each tool's own `minecraft:tool` rule now: the rule whose
    /// selector is `#minecraft:mineable/pickaxe`, matched through the loaded block tag.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_tool_speed_matches_the_pickaxe_rule() {
        for (tier, speed) in [
            ("wooden", 2.0_f32),
            ("stone", 4.0),
            ("iron", 6.0),
            ("diamond", 8.0),
            ("netherite", 9.0),
            ("golden", 12.0),
        ] {
            assert_eq!(
                mining_tool_speed(&format!("{tier}_pickaxe"), "stone"),
                speed,
                "{tier}_pickaxe on mineable/pickaxe"
            );
            // A pickaxe against a shovel block keeps the component default.
            assert_eq!(mining_tool_speed(&format!("{tier}_pickaxe"), "dirt"), 1.0);
            // Swords never carry a mineable/<kind> rule, so they stay at the default.
            assert_eq!(mining_tool_speed(&format!("{tier}_sword"), "stone"), 1.0);
        }
        // Bare hand and non-tools have no tool component at all.
        assert_eq!(mining_tool_speed("", "stone"), 1.0);
        assert_eq!(mining_tool_speed("apple", "stone"), 1.0);
        // A matching item on a block outside every rule is still the default.
        assert_eq!(mining_tool_speed("diamond_pickaxe", "glass"), 1.0);
        // The registry-side resolver still answers the mineable/<kind> encoding or -1.
        assert!((-1..=4).contains(&preferred_mining_tool(1)));
    }

    /// Shears and swords carry block-specific rules only: an explicit block name
    /// (`minecraft:cobweb`, `minecraft:vine`) and a `#tag` (`#minecraft:leaves`,
    /// `#minecraft:wool`, `#minecraft:sword_efficient`). Both selector forms resolve
    /// through the loaded registry, so a pack-extended tag answers without a code change.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_shears_and_sword_have_their_component_speeds() {
        // Shears: cobweb/leaves 15, wool 5, vine & glow lichen 2, else the default.
        assert_eq!(mining_tool_speed("shears", "cobweb"), 15.0);
        assert_eq!(mining_tool_speed("shears", "oak_leaves"), 15.0);
        assert_eq!(mining_tool_speed("shears", "red_wool"), 5.0);
        assert_eq!(mining_tool_speed("shears", "vine"), 2.0);
        assert_eq!(mining_tool_speed("shears", "glow_lichen"), 2.0);
        assert_eq!(mining_tool_speed("shears", "stone"), 1.0);
        // Sword: cobweb 15, #minecraft:sword_efficient 1.5, else the default.
        assert_eq!(mining_tool_speed("diamond_sword", "cobweb"), 15.0);
        assert_eq!(mining_tool_speed("iron_sword", "oak_leaves"), 1.5);
        assert_eq!(mining_tool_speed("iron_sword", "pumpkin"), 1.5);
        assert_eq!(mining_tool_speed("iron_sword", "chorus_plant"), 1.5);
        assert_eq!(mining_tool_speed("iron_sword", "stone"), 1.0);
        // A non-tool with a matching-looking name is the bare hand.
        assert_eq!(mining_tool_speed("wooden_sword_but_not_an_item", "cobweb"), 1.0);
    }

    /// `Tool.isCorrectForDrops`: the first matching rule that carries the flag decides.
    /// A sword's `#minecraft:sword_efficient` rule carries none, so leaves take the
    /// `false` default, while its `minecraft:cobweb` rule says `true`.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_correct_for_drops_reads_the_tool_component() {
        let cobweb = name_to_state("cobweb").expect("cobweb state");
        let stone = name_to_state("stone").expect("stone state");
        let leaves = name_to_state("oak_leaves").expect("leaves state");
        assert_eq!(tool_correct_for_drops("diamond_sword", cobweb), Some(true));
        assert_eq!(tool_correct_for_drops("diamond_sword", leaves), Some(false));
        assert_eq!(tool_correct_for_drops("diamond_pickaxe", stone), Some(true));
        // `#minecraft:incorrect_for_wooden_tool` (needs_stone ∪ needs_iron ∪ needs_diamond)
        // refuses a diamond block for a wooden pickaxe; netherite's list is
        // `#minecraft:needs_diamond_tool` only, so the same block passes its mineable rule.
        let diamond_block = name_to_state("diamond_block").expect("diamond block state");
        assert_eq!(
            tool_correct_for_drops("wooden_pickaxe", diamond_block),
            Some(false)
        );
        assert_eq!(
            tool_correct_for_drops("netherite_pickaxe", diamond_block),
            Some(true)
        );
        // An item with no tool component answers nothing at all.
        assert_eq!(tool_correct_for_drops("apple", stone), None);
        assert_eq!(tool_speed_for_block("apple", stone), None);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_efficiency_only_applies_above_speed_one() {
        // Diamond pickaxe + Efficiency V: 8 + 26 = 34.
        let mut c = ctx("diamond_pickaxe", "stone");
        c.efficiency_level = 5;
        assert_eq!(vanilla_destroy_speed(&c), 34.0);
        // Efficiency never applies to a bare hand or a wrong tool (speed 1).
        let mut wrong = ctx("diamond_pickaxe", "dirt");
        wrong.efficiency_level = 5;
        assert_eq!(vanilla_destroy_speed(&wrong), 1.0);
        let mut hand = ctx("", "stone");
        hand.efficiency_level = 5;
        assert_eq!(vanilla_destroy_speed(&hand), 1.0);
        // But it does apply to a 1.5 sword-efficient match.
        let mut sword = ctx("iron_sword", "oak_leaves");
        sword.efficiency_level = 2;
        assert_eq!(vanilla_destroy_speed(&sword), 1.5 + 5.0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_haste_conduit_and_the_fatigue_switch_table() {
        // Diamond pickaxe + Efficiency V + Haste II: 34 * 1.4 = 47.6.
        let mut c = ctx("diamond_pickaxe", "stone");
        c.efficiency_level = 5;
        c.haste_amplifier = Some(1);
        assert!((vanilla_destroy_speed(&c) - 47.6).abs() < 0.001);
        // Conduit Power I (amp 0) alone: 34 * 1.2 = 40.8.
        c.haste_amplifier = None;
        c.conduit_power_amplifier = Some(0);
        assert!((vanilla_destroy_speed(&c) - 40.8).abs() < 0.001);
        // The stronger of the two wins: Haste 0 vs Conduit 2 -> x1.6.
        c.haste_amplifier = Some(0);
        c.conduit_power_amplifier = Some(2);
        assert!((vanilla_destroy_speed(&c) - 54.4).abs() < 0.001);
        // Mining Fatigue I-IV is the hardcoded LivingEntity switch table.
        for (amplifier, factor) in [(0, 0.3), (1, 0.09), (2, 0.0027), (3, 0.00081)] {
            let mut tired = ctx("diamond_pickaxe", "stone");
            tired.efficiency_level = 5;
            tired.mining_fatigue_amplifier = Some(amplifier);
            assert_eq!(
                vanilla_destroy_speed(&tired),
                34.0 * factor as f32,
                "fatigue amplifier {amplifier}"
            );
        }
        // Amplifier above III clamps to the last switch arm, like vanilla's default.
        let mut over = ctx("diamond_pickaxe", "stone");
        over.efficiency_level = 5;
        over.mining_fatigue_amplifier = Some(7);
        assert!((vanilla_destroy_speed(&over) - 34.0 * 0.00081).abs() < 1e-6);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_water_and_airborne_penalties() {
        let base = ctx("diamond_pickaxe", "stone");
        assert_eq!(vanilla_destroy_speed(&base), 8.0);
        // Underwater without Aqua Affinity: x0.2.
        let mut wet = base;
        wet.submerged_in_water = true;
        assert_eq!(vanilla_destroy_speed(&wet), 1.6);
        // Aqua Affinity cancels the water penalty completely.
        wet.has_aqua_affinity = true;
        assert_eq!(vanilla_destroy_speed(&wet), 8.0);
        // Airborne (jumping / flying / falling): x0.2 even on dry land.
        let mut air = base;
        air.on_ground = false;
        assert_eq!(vanilla_destroy_speed(&air), 1.6);
        // Wet and airborne stack to x0.04, in vanilla order.
        air.submerged_in_water = true;
        assert_eq!(vanilla_destroy_speed(&air), 0.32);
        air.has_aqua_affinity = true;
        assert_eq!(vanilla_destroy_speed(&air), 1.6);
    }

    #[test]
    fn p5e_parity_mining_ticks_harvest_and_instant_thresholds() {
        // Stone (1.5) with a correct tool at diamond speed (8): 8/1.5/30 -> 6 ticks.
        assert_eq!(vanilla_mining_ticks(1.5, true, 8.0), 6);
        // The same tool without drops pays the /100 rate: 8/1.5/100 -> 19 ticks.
        assert_eq!(vanilla_mining_ticks(1.5, false, 8.0), 19);
        // Zero-hardness blocks break instantly, as does any fast enough tool.
        assert_eq!(vanilla_mining_ticks(0.0, true, 1.0), 0);
        assert_eq!(vanilla_mining_ticks(0.0, false, 1.0), 0);
        assert_eq!(vanilla_mining_ticks(1.0, true, 30.0), 0);
        // Just under the threshold needs a second tick of progress.
        assert_eq!(vanilla_mining_ticks(1.0, true, 29.9), 2);
        // Bedrock (-1) is unbreakable; so is zero effective speed.
        assert_eq!(vanilla_mining_ticks(-1.0, true, 34.0), u32::MAX);
        assert_eq!(vanilla_mining_ticks(50.0, true, 0.0), u32::MAX);
        // Obsidian with a diamond pickaxe: 8/50/30 -> ceil(187.5) = 188 ticks.
        assert_eq!(vanilla_mining_ticks(50.0, true, 8.0), 188);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mining_inputs_break_profile_covers_hand_and_every_tool_tier() {
        for (item, speed, expected_ticks) in [
            ("", 1.0_f32, 45),
            ("wooden_pickaxe", 2.0, 23),
            ("stone_pickaxe", 4.0, 12),
            ("iron_pickaxe", 6.0, 8),
            ("diamond_pickaxe", 8.0, 6),
            ("netherite_pickaxe", 9.0, 5),
            ("golden_pickaxe", 12.0, 4),
        ] {
            let inputs = MiningInputs {
                base_speed: mining_tool_speed(item, "stone"),
                hardness: 1.5,
                can_harvest: true,
                ..MiningInputs::default()
            };
            let profile = evaluate_break_profile(&inputs);
            assert_eq!(profile.speed_multiplier, speed, "{item}");
            assert!(profile.can_harvest, "{item}");
            assert!(
                (profile.progress_per_tick - speed / 1.5 / 30.0).abs() < 1e-6,
                "{item}"
            );
            assert!(!profile.instant_break, "{item}");
            assert_eq!(profile.expected_ticks, expected_ticks, "{item}");
        }
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn mining_inputs_break_profile_applies_effects_penalties_and_harvest() {
        let inputs = MiningInputs {
            base_speed: mining_tool_speed("diamond_pickaxe", "stone"),
            hardness: 1.5,
            can_harvest: true,
            efficiency_level: 5,
            haste_amplifier: Some(1),
            ..MiningInputs::default()
        };
        let profile = evaluate_break_profile(&inputs);
        assert!((profile.speed_multiplier - 47.6).abs() < 0.001);
        assert!((profile.progress_per_tick - 47.6 / 1.5 / 30.0).abs() < 0.0001);
        assert!(profile.instant_break);
        assert_eq!(profile.expected_ticks, 0);

        let mut conduit = inputs;
        conduit.haste_amplifier = None;
        conduit.conduit_power_amplifier = Some(0);
        assert!((evaluate_break_profile(&conduit).speed_multiplier - 40.8).abs() < 0.001);
        conduit.haste_amplifier = Some(0);
        conduit.conduit_power_amplifier = Some(2);
        assert!((evaluate_break_profile(&conduit).speed_multiplier - 54.4).abs() < 0.001);

        let mut fatigued = inputs;
        fatigued.mining_fatigue_amplifier = Some(1);
        assert!((evaluate_break_profile(&fatigued).speed_multiplier - 47.6 * 0.09).abs() < 0.001);

        let mut wet_airborne = inputs;
        wet_airborne.submerged_in_water = true;
        wet_airborne.on_ground = false;
        assert!((evaluate_break_profile(&wet_airborne).speed_multiplier - 47.6 / 25.0).abs() < 0.001);
        wet_airborne.has_aqua_affinity = true;
        assert!((evaluate_break_profile(&wet_airborne).speed_multiplier - 47.6 / 5.0).abs() < 0.001);

        let wrong_tool = evaluate_break_profile(&MiningInputs {
            can_harvest: false,
            efficiency_level: 0,
            haste_amplifier: None,
            ..inputs
        });
        assert!(!wrong_tool.can_harvest);
        assert!((wrong_tool.progress_per_tick - 8.0 / 1.5 / 100.0).abs() < 1e-6);
        assert_eq!(wrong_tool.expected_ticks, 19);
    }

    #[test]
    fn mining_inputs_break_profile_marks_the_instant_break_threshold() {
        let mut inputs = MiningInputs {
            base_speed: 29.9,
            hardness: 1.0,
            can_harvest: true,
            ..MiningInputs::default()
        };
        let below = evaluate_break_profile(&inputs);
        assert!(!below.instant_break);
        assert_eq!(below.expected_ticks, 2);

        inputs.base_speed = 30.0;
        let at = evaluate_break_profile(&inputs);
        assert!(at.instant_break);
        assert_eq!(at.expected_ticks, 0);

        inputs.hardness = -1.0;
        inputs.base_speed = f32::MAX;
        let bedrock = evaluate_break_profile(&inputs);
        assert!(!bedrock.instant_break);
        assert_eq!(bedrock.expected_ticks, u32::MAX);
    }

    #[test]
    fn p5e_parity_legacy_modifier_path_matches_the_fatigue_table() {
        // The pre-existing helper had to learn the same switch table; a
        // fatigue-II run must produce 0.0027, not the old 0.3^3 = 0.027.
        assert_eq!(
            mining_speed_with_modifiers(6.0, false, 0, None, Some(2), false, true),
            6.0 * 0.0027
        );
        assert_eq!(
            mining_speed_with_modifiers(6.0, false, 0, None, Some(3), false, true),
            6.0 * 0.00081
        );
    }
    /// P1-3 — the shipped `effects` blocks are the source of truth: each
    /// enchantment's `effects` component values are parsed out of
    /// `datapacks/vanilla/data/minecraft/enchantment/*.json`, and the live
    /// readers answer from that parse instead of from a formula in this file.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_datapack_enchantment_effects_carry_the_pack_values() {
        let pack = std::path::Path::new(DATAPACK_DIRECTORY)
            .join("vanilla/data/minecraft/enchantment");
        if !pack.is_dir() {
            // No extracted 1.21.1 pack on disk: every reader keeps its pinned
            // fallback, which the sibling parity tests pin.
            return;
        }
        let parsed = |name: &str| {
            let body = std::fs::read_to_string(pack.join(format!("{name}.json")))
                .unwrap_or_else(|error| panic!("`{name}.json` reads: {error}"));
            parse_enchantment_effects(&body)
        };

        // sharpness.json: `minecraft:damage` -> add linear(1.0, +0.5).
        let sharpness = parsed("sharpness");
        let damage = sharpness
            .values
            .get("minecraft:damage")
            .expect("sharpness carries minecraft:damage");
        assert_eq!(damage.len(), 1, "one add effect");
        assert_eq!(damage[0].at(1), 1.0);
        assert_eq!(damage[0].at(5), 3.0);

        // density.json: `minecraft:smash_damage_per_fallen_block`
        // -> add linear(0.5, +0.5), i.e. half a point per level.
        let density = parsed("density");
        let per_block = density
            .values
            .get("minecraft:smash_damage_per_fallen_block")
            .expect("density carries the smash component");
        assert_eq!(per_block[0].at(1), 0.5);
        assert_eq!(per_block[0].at(3), 1.5);

        // breach.json: `minecraft:armor_effectiveness` -> add linear(-0.15,
        // -0.15) onto the 1.0 effectiveness fraction.
        let breach = parsed("breach");
        let effectiveness = breach
            .values
            .get("minecraft:armor_effectiveness")
            .expect("breach carries armor_effectiveness");
        assert_eq!(effectiveness[0].at(1), -0.15);
        assert!((effectiveness[0].at(4) + 0.6).abs() < 1e-9);

        // sweeping_edge.json: `minecraft:attributes` ->
        // `player.sweeping_damage_ratio` `add_value` of the fraction
        // (level + 1) / (level + 2), which needs `minecraft:fraction` support.
        let sweeping = parsed("sweeping_edge");
        let ratio = sweeping
            .attributes
            .iter()
            .find(|effect| effect.attribute == "minecraft:player.sweeping_damage_ratio")
            .expect("sweeping_edge carries the ratio attribute");
        assert_eq!(ratio.operation, ItemAttrOp::AddValue);
        assert!((ratio.amount.at(1) - 0.5).abs() < 1e-9);
        assert!((ratio.amount.at(2) - 2.0 / 3.0).abs() < 1e-9);
        assert!((ratio.amount.at(3) - 0.75).abs() < 1e-9);

        // wind_burst.json: `minecraft:post_attack` -> explode radius 3.5 with
        // the fall-distance 1.5 requirement.
        let wind = parsed("wind_burst");
        assert_eq!(
            wind.wind_burst,
            Some(WindBurstEffect {
                radius: 3.5,
                fall_distance_min: 1.5,
            })
        );

        // protection.json: `minecraft:damage_protection` -> add linear(1.0,
        // +1.0), one protection point per level.
        let protection = parsed("protection");
        let points = protection
            .values
            .get("minecraft:damage_protection")
            .expect("protection carries damage_protection");
        assert_eq!(points[0].at(1), 1.0);
        assert_eq!(points[0].at(4), 4.0);
    }

    /// P1-3 — the live readers are wired to the parsed effects: with the vanilla
    /// pack enabled they answer from the JSON, and a checkout without it falls
    /// back to the same documented formula (logged once).
    #[test]
    #[cfg(megu_vanilla_data)]
    fn p5e_parity_effect_readers_answer_from_the_enabled_pack() {
        let pack = std::path::Path::new(DATAPACK_DIRECTORY)
            .join("vanilla/data/minecraft/enchantment");
        if !pack.is_dir() {
            return;
        }
        let _guard = crate::world_guard();
        crate::reload_datapacks(std::path::Path::new(DATAPACK_DIRECTORY), None, false)
            .expect("the checked-out vanilla pack loads");
        assert!(vanilla_datapack_loaded(), "the vanilla pack is enabled");
        let density = enchant_id("density").expect("density id");
        assert!(
            loaded_enchantment_effects(density).is_some(),
            "the pack's density definition is loaded"
        );
        // `smash_damage_per_fallen_block` 0.5 + 0.5/level over the fallen blocks.
        assert_eq!(density_smash_bonus_damage(3, 4.0), 6.0);
        assert_eq!(density_smash_bonus_damage(0, 4.0), 0.0);
        // `armor_effectiveness` -0.15/level off the 1.0 fraction.
        assert!((breach_effective_armor_fraction(4) - 0.4).abs() < 1e-6);
        assert_eq!(breach_effective_armor_fraction(0), 1.0);
        // `player.sweeping_damage_ratio` `(level + 1) / (level + 2)`.
        assert!((sweeping_damage_ratio(1) - 0.5).abs() < 1e-6);
        assert!((sweeping_damage_ratio(3) - 0.75).abs() < 1e-6);
        assert!((sweeping_edge_damage(3, 10.0) - 8.5).abs() < 1e-5);
        // `post_attack` explode radius 3.5 and its 1.5 fall-distance gate.
        assert_eq!(wind_burst_bounce_strength(3, 4.0, false), 10.5);
        assert_eq!(wind_burst_bounce_strength(3, 1.5, false), 0.0);
        // `minecraft:damage` add linear(1.0, +0.5).
        assert_eq!(
            enchantment_effect_value("sharpness", "minecraft:damage", 5, 0.0),
            Some(3.0)
        );
    }

    /// P1-9 — `Player.attack` tests `this.distanceToSqr(livingEntity) < 9.0`
    /// against each candidate, so a neighbour that sits inside the primary
    /// target's inflated box but more than three blocks from the attacker is
    /// never swept, and the bound is strict.
    #[test]
    fn p5e_parity_sweep_radius_is_measured_per_candidate() {
        let attacker = [0.0, 64.0, 0.0];
        // Primary target 2.5 blocks away: the old single-distance check
        // (distSq 6.25 <= 9.0) said every candidate in the box was swept.
        let target = PlayerAabb {
            min: [2.2, 64.0, -0.3],
            max: [2.8, 65.8, 0.3],
        };
        let player_box = |x: f64, z: f64| PlayerAabb {
            min: [x - 0.3, 64.0, z - 0.3],
            max: [x + 0.3, 65.8, z + 0.3],
        };
        let sweep = |candidate: PlayerAabb| {
            sweeping_attack(1.0, true, false, false, attacker, target, candidate, 8.0, 0).eligible
        };

        // Inside `target.inflate(1.0, 0.25)` but 3.1 blocks from the attacker:
        // vanilla excludes it, the old target-center check swept it.
        assert!(
            target.inflate(1.0, 0.25).intersects(player_box(3.1, 0.0)),
            "the candidate is inside the inflated search box"
        );
        assert!(!sweep(player_box(3.1, 0.0)), "3.1 blocks is out of reach");

        // 2.9 blocks away, still inside the inflated box: swept.
        assert!(sweep(player_box(2.9, 0.0)));

        // Exactly 3.0 blocks: distSq == 9.0 and the bound is strict.
        assert!(!sweep(player_box(3.0, 0.0)), "`< 9.0` is strict");

        // A candidate outside the inflated box is never swept, however close.
        assert!(!sweep(player_box(2.9, 2.0)));
    }
}

#[cfg(all(test, megu_vanilla_data))]
mod p8b2_parity_enchantment_and_stats_tests {
    use super::*;

    #[test]
    fn p8b2_parity_armor_mobility_and_mining_enchantments() {
        assert_eq!(depth_strider_underwater_factor(-1), 0.0);
        assert_eq!(depth_strider_underwater_factor(1), 1.0 / 3.0);
        assert_eq!(depth_strider_underwater_factor(3), 1.0);
        assert_eq!(depth_strider_underwater_factor(10), 1.0);
        assert_eq!(soul_speed_on_soul_block_bonus(3, false), 0.0);
        assert!((soul_speed_on_soul_block_bonus(3, true) - 0.0615).abs() < 1e-6);
        // Swift Sneak's own contribution is datapack content
        // (`enchantment/swift_sneak.json` -> `effects.minecraft:attributes`),
        // so what stays pinned here is the attribute row it adds onto:
        // `player.sneaking_speed` = 0.3, range [0.0, 1.0].
        let sneak = vanilla_attr_spec("player.sneaking_speed").expect("sneaking_speed");
        assert_eq!(sneak.default, 0.3);
        assert_eq!((sneak.min, sneak.max), (0.0, 1.0));
        assert_eq!(frost_walker_freeze_radius(0), 0);
        assert_eq!(frost_walker_freeze_radius(1), 3);
        assert_eq!(frost_walker_freeze_radius(2), 4);
        assert_eq!(frost_walker_freeze_radius(100), 16);
        assert_eq!(respiration_air_loss_probability(0), 1.0);
        assert_eq!(respiration_air_loss_probability(3), 0.25);
        assert!(respiration_preserves_air(3, 0.74));
        assert!(!respiration_preserves_air(3, 0.75));
        assert_eq!(aqua_affinity_mining_factor(0, true), 0.2);
        assert_eq!(aqua_affinity_mining_factor(1, true), 1.0);
        assert_eq!(aqua_affinity_mining_factor(0, false), 1.0);
        assert_eq!(feather_falling_damage_reduction(0), 0.0);
        assert!((feather_falling_damage_reduction(4) - 0.48).abs() < 1e-6);
        assert_eq!(feather_falling_damage_reduction(10), 0.8);
        assert!(thorns_triggers(3, 0.44));
        assert!(!thorns_triggers(3, 0.46));
        for damage in 1..=4 {
            assert_eq!(thorns_damage(3, damage), damage);
        }
    }

    #[test]
    fn p8b2_parity_crossbow_trident_and_mace_enchantments() {
        assert_eq!(quick_charge_crossbow_ticks(0), 25);
        assert_eq!(quick_charge_crossbow_ticks(1), 20);
        assert_eq!(quick_charge_crossbow_ticks(2), 15);
        assert_eq!(quick_charge_crossbow_ticks(3), 10);
        assert_eq!(quick_charge_crossbow_ticks(9), 10);
        assert_eq!(multishot_projectile_angles(0), &[0.0]);
        assert_eq!(multishot_projectile_angles(1), &[-10.0, 0.0, 10.0]);
        assert_eq!(piercing_max_entities(0), 1);
        assert_eq!(piercing_max_entities(4), 5);
        assert_eq!(density_smash_bonus_damage(2, 6.0), 6.0);
        assert_eq!(density_smash_bonus_damage(5, -1.0), 0.0);
        assert!((breach_effective_armor_fraction(4) - 0.4).abs() < 1e-6);
        assert_eq!(breach_effective_armor_fraction(0), 1.0);
        assert_eq!(wind_burst_bounce_strength(3, 4.0, false), 10.5);
        assert_eq!(wind_burst_bounce_strength(2, 1.5, false), 0.0);
        assert_eq!(wind_burst_bounce_strength(2, 4.0, true), 0.0);
        assert_eq!(riptide_dash_velocity(2, false, 20, 0.0, 0.0), None);
        assert_eq!(riptide_dash_velocity(2, true, 9, 0.0, 0.0), None);
        let forward = riptide_dash_velocity(2, true, 10, 0.0, 0.0).unwrap();
        assert!((forward[2] - 2.25).abs() < 1e-6);
        assert!(forward[0].abs() < 1e-6 && forward[1].abs() < 1e-6);
        let up = riptide_dash_velocity(1, true, 10, 0.0, -90.0).unwrap();
        assert!((up[1] - 1.5).abs() < 1e-6);
        assert!(!channeling_strikes_lightning(1, false, true, true, true, false));
        assert!(!channeling_strikes_lightning(1, true, false, true, true, false));
        assert!(!channeling_strikes_lightning(1, true, true, false, true, false));
        assert!(channeling_strikes_lightning(1, true, true, true, true, false));
        assert!(channeling_strikes_lightning(1, true, true, true, false, true));
        assert!(!channeling_strikes_lightning(0, true, true, true, true, true));
    }

    #[test]
    fn p8b2_parity_all_nine_stat_categories_and_award_stats_wire() {
        assert!(include_str!("../proto/src/data_v767.rs").lines().any(|line| {
            line.trim() == "(PacketPhase::Play, PacketDir::Clientbound, \"award_stats\", 0x04),"
        }));
        let categories = [
            StatCategory::Mined,
            StatCategory::Crafted,
            StatCategory::Used,
            StatCategory::Broken,
            StatCategory::PickedUp,
            StatCategory::Dropped,
            StatCategory::Killed,
            StatCategory::KilledBy,
            StatCategory::Custom,
        ];
        let mut stats = PlayerStats::new();
        let mut entries = Vec::new();
        for (category, kind) in categories.into_iter().enumerate() {
            assert_eq!(StatCategory::from_id(category as i32), Some(kind));
            let id = 10 + category as i32;
            let value = 100 + category as i32;
            stats.increment(kind, id, value);
            entries.push((category as u8, id, value));
            assert_eq!(stats.get(kind, id), value);
        }
        assert_eq!(stats.len(), 9);
        let payload = encode_award_stats_0x04(&entries);
        assert_eq!(payload, encode_award_stats(&stats));
        assert_eq!(payload[0], 9);
        let mut input = payload.as_slice();
        assert_eq!(decode_award_stats(&mut input), Some(stats));
        assert_eq!(encode_award_stats_0x04(&[]), vec![0]);
        assert_eq!(
            encode_award_stats_0x04(&[(8, 7, -1)]),
            vec![1, 8, 7, 0xff, 0xff, 0xff, 0xff, 0x0f]
        );
    }

    #[test]
    fn p8b2_parity_custom_stat_registry_ids_and_packet_framing() {
        let custom = [
            ("minecraft:play_time", 1),
            ("minecraft:time_since_rest", 4),
            ("minecraft:walk_one_cm", 6),
            ("minecraft:jump", 21),
            ("minecraft:damage_dealt", 23),
            ("minecraft:damage_taken", 26),
            ("minecraft:deaths", 30),
            ("minecraft:mob_kills", 31),
        ];
        let mut stats = PlayerStats::new();
        for &(name, id) in &custom {
            assert_eq!(v767_custom_stat_id(name), Some(id));
            stats.increment(StatCategory::Custom, id, 128 + id);
            assert_eq!(stats.get(StatCategory::Custom, id), 128 + id);
        }
        assert_eq!(v767_custom_stat_id("minecraft:unknown"), None);

        let entries: Vec<_> = custom
            .iter()
            .map(|&(_, id)| (StatCategory::Custom as u8, id, 128 + id))
            .collect();
        let payload = encode_award_stats_0x04(&entries);
        assert_eq!(payload, encode_award_stats(&stats));
        let mut packet = Vec::new();
        write_varint(&mut packet, (payload.len() + 1) as i64);
        write_varint(&mut packet, 0x04);
        packet.extend_from_slice(&payload);
        assert_eq!(&packet[0..3], &[34, 4, 8]);
        let mut body = &packet[2..];
        assert_eq!(decode_award_stats(&mut body), Some(stats));
    }

    fn enchanted_item(item: &str, ench: &[(i64, i64)]) -> Stack {
        let mut comps = Vec::new();
        comp_set(&mut comps, COMP_ENCHANTMENTS, enchantments_data(ench, true));
        (name_to_item(item).unwrap(), 1, comps)
    }

        #[test]
    fn p8b2_frost_walker_freezes_still_water_around_grounded_feet() {
        
        if crate::test_support::isolated_world_test() {
            return;
        }
        // Data-driven vanilla behaviour reads the dynamic registries; the
        // harness never runs the boot scan, so mount the vanilla pack here.
        crate::reload_datapacks(std::path::Path::new("datapacks"), None, false).expect("vanilla loads");
        let _guard = crate::world_guard();
        let (client, _rx) = crate::effect_tests::client_pair();
        let dim = DimId::Overworld;
        let Some(air) = name_to_state("air") else {
            return;
        };
        let Some(water) = name_to_state("water") else {
            return;
        };
        let Some(frosted) = name_to_state("frosted_ice") else {
            return;
        };
        // Level-1 Frost Walker (radius 3) over a small pool: save the cells,
        // lay still water sources with air above, and stand on them.
        let mut saved = Vec::new();
        for dx in -2..=2i32 {
            for dy in 68..=72i32 {
                for dz in -2..=2i32 {
                    saved.push((dx, dy, dz, block_at_dim(dim, dx, dy, dz)));
                    set_block_dim(dim, dx, dy, dz, air);
                }
            }
        }
        for (wx, wz) in [(0, 0), (1, 0), (-1, -1), (2, 1)] {
            set_block_dim(dim, wx, 69, wz, water);
        }
        // Flowing (non-source) water one cell over must NOT freeze.
        let reg = crate::block_registry::breg().unwrap();
        let flowing = reg.with_prop(water, "level", "1");
        set_block_dim(dim, -2, 69, 2, flowing);
        {
            let mut p = client.pos.lock().unwrap_or_else(|e| e.into_inner());
            *p = (0.0, 70.0, 0.0, 0.0, 0.0, true);
        }
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(8, enchanted_item("leather_boots", &[(14, 1)]));

        // Live wiring: the movement-exhaustion tick hook runs the freeze.
        player_movement_exhaustion(&client, (0.0, 70.0, 0.0));
        let frozen = |x, z| reg.name_of(block_at_dim(dim, x, 69, z)) == "minecraft:frosted_ice";
        assert!(frozen(0, 0), "source under the feet freezes");
        assert!(frozen(1, 0), "source inside the radius freezes");
        assert!(frozen(-1, -1), "source inside the radius freezes");
        assert!(
            reg.name_of(block_at_dim(dim, -2, 69, 2)) == "minecraft:water",
            "flowing water never freezes"
        );
        let _ = frosted;
        // Airborne the freeze refuses; without boots it refuses too.
        client.pos.lock().unwrap_or_else(|e| e.into_inner()).5 = false;
        set_block_dim(dim, 0, 69, 0, water);
        assert_eq!(frost_walker_freeze(&client), 0);
        assert_eq!(reg.name_of(block_at_dim(dim, 0, 69, 0)), "minecraft:water");
        client.pos.lock().unwrap_or_else(|e| e.into_inner()).5 = true;
        client
            .inv
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&8);
        assert_eq!(frost_walker_freeze(&client), 0);
        for (x, y, z, st) in saved {
            set_block_dim(dim, x, y, z, st);
        }
    }


}

// ============================================================================
// Lane VANILLA-TRIALS: 1.21.1 trial spawner, vault / ominous vault, brush
// archaeology, and copper oxidation / waxing / scraping / lightning
// de-oxidation mechanics.
// ============================================================================

/// Ticks a finished trial spawner stays dormant before it can detect players
/// again: 30 real-time minutes at 20 ticks per second (`TrialSpawner`
/// `DEFAULT_TARGET_COOLDOWN_LENGTH`).
const TRIAL_SPAWNER_COOLDOWN_TICKS: u32 = 36_000;
/// `TrialSpawnerConfig.DEFAULT` (`TrialSpawnerConfig.<clinit>`:
/// `totalMobs 6.0`, `simultaneousMobs 2.0`, `totalMobsAddedPerPlayer 2.0`,
/// `simultaneousMobsAddedPerPlayer 1.0`, `spawnRange 4`,
/// `ticksBetweenSpawn 40`).
const TRIAL_SPAWNER_BASE_MOBS: u32 = 6;
/// Extra wave mobs per additional detected player (the first player is the
/// base), the simultaneous-slot base and its per-player step.
const TRIAL_SPAWNER_MOBS_PER_EXTRA_PLAYER: u32 = 2;
const TRIAL_SPAWNER_BASE_SIMULTANEOUS: u32 = 2;
const TRIAL_SPAWNER_SIMULTANEOUS_PER_EXTRA_PLAYER: u32 = 1;

/// One trial spawner's live wave state, mirroring `TrialSpawnerData` plus the
/// `TrialSpawnerState` transitions that matter to a server tick.
///
/// Vanilla keys the detected set by player UUID; the live detection signal is a
/// position snapshot, and every derived quantity
/// (`calculateTargetTotalMobs`, `calculateTargetSimultaneousMobs`, the eject
/// loop) is a function of the detected *count* alone — so the count is the fact
/// carried here.
struct TrialSpawnerState {
    detected_players: usize,
    ominous: bool,
    spawned_count: u32,
    killed_count: u32,
    cooldown_remaining: u32,
}

impl TrialSpawnerState {
    fn new() -> Self {
        Self {
            detected_players: 0,
            ominous: false,
            spawned_count: 0,
            killed_count: 0,
            cooldown_remaining: 0,
        }
    }

    /// A player entered detection range. `carrying_omen` is the vanilla Trial
    /// Omen check: any detected player with the omen flips the whole trial
    /// ominous, which strengthens the wave and upgrades the reward key. The
    /// live tick adopts the scan's count through [`Self::observe_players`]; the
    /// incremental form is the fixture those transitions are pinned with.
    #[cfg(test)]
    fn detect_player(&mut self, carrying_omen: bool) {
        self.detected_players = self.detected_players.saturating_add(1);
        if carrying_omen {
            self.ominous = true;
        }
    }

    /// Adopt the live detection count for this tick. The scan replaces the set
    /// (`TrialSpawnerData.reset` clears it when nobody is in range) and an
    /// omen-carrier who is still in range keeps the trial ominous.
    fn observe_players(&mut self, detected: usize, carrying_omen: bool) {
        self.detected_players = detected;
        if detected > 0 && carrying_omen {
            self.ominous = true;
        }
    }

    fn player_count(&self) -> usize {
        self.detected_players
    }

    /// Total mobs the wave commits to for `n` detected players:
    /// `TrialSpawnerConfig.calculateTargetTotalMobs(additionalPlayers)`.
    ///
    /// The wave shape is the *config's*, and a trial chamber's `ominous_config`
    /// is a structure block-entity fact this port cannot read yet, so an ominous
    /// trial changes the reward table ([`Self::finish_wave`]) but not the wave
    /// here — substituting a made-up bonus would be a fabricated config.
    fn total_mobs_for_players(&self, n: usize) -> u32 {
        let players = n.max(1) as u32;
        TRIAL_SPAWNER_BASE_MOBS + TRIAL_SPAWNER_MOBS_PER_EXTRA_PLAYER * (players - 1)
    }

    fn total_mobs(&self) -> u32 {
        self.total_mobs_for_players(self.player_count())
    }

    /// How many wave mobs may be alive at once for `n` detected players:
    /// `TrialSpawnerConfig.calculateTargetSimultaneousMobs(additionalPlayers)`.
    fn simultaneous_mobs_for_players(&self, n: usize) -> u32 {
        let players = n.max(1) as u32;
        TRIAL_SPAWNER_BASE_SIMULTANEOUS + TRIAL_SPAWNER_SIMULTANEOUS_PER_EXTRA_PLAYER * (players - 1)
    }

    fn simultaneous_mobs(&self) -> u32 {
        self.simultaneous_mobs_for_players(self.player_count())
    }

    /// The ticks left in the post-wave cooldown; [`Self::tick`] returns the same
    /// value for the live path, so this is the read-only fixture form.
    #[cfg(all(test, megu_vanilla_data))]
    fn cooldown_remaining(&self) -> u32 {
        self.cooldown_remaining
    }

    /// Advance one tick; returns the remaining cooldown ticks.
    fn tick(&mut self) -> u32 {
        self.cooldown_remaining = self.cooldown_remaining.saturating_sub(1);
        self.cooldown_remaining
    }

    /// Mobs the spawner may still spawn right now: bounded by both the
    /// per-player simultaneous cap (minus mobs still alive) and the mobs left
    /// in the wave. Zero while the post-wave cooldown runs.
    fn mobs_to_spawn(&self) -> u32 {
        if self.cooldown_remaining > 0 {
            return 0;
        }
        let alive = self.spawned_count.saturating_sub(self.killed_count);
        let slots = self.simultaneous_mobs().saturating_sub(alive);
        let remaining = self.total_mobs().saturating_sub(self.spawned_count);
        slots.min(remaining)
    }

    /// Wave mobs committed so far (`TrialSpawnerData.totalMobsSpawned`).
    fn spawned_count(&self) -> u32 {
        self.spawned_count
    }

    /// Wave mobs already gone (`TrialSpawnerData.currentMobs` minus the tracked
    /// entities).
    fn killed_count(&self) -> u32 {
        self.killed_count
    }

    fn record_spawned(&mut self, count: u32) {
        self.spawned_count += count;
    }

    fn record_killed(&mut self, count: u32) {
        self.killed_count = self.killed_count.saturating_add(count).min(self.spawned_count);
    }

    /// The wave is over once every committed mob spawned and was killed.
    fn wave_complete(&self) -> bool {
        self.player_count() > 0
            && self.spawned_count >= self.total_mobs()
            && self.killed_count >= self.spawned_count
    }

    /// `TrialSpawnerState.EJECTING_REWARD` then `COOLDOWN`: one eject per
    /// detected player out of the config's `loot_tables_to_eject`, rolled by the
    /// shared loot engine (`spawners/trial_chamber/*`), followed by the
    /// 30-minute cooldown. `seed` is the eject roll's only input, so the same
    /// wave and seed re-eject the same stacks.
    fn finish_wave(&mut self, seed: i64) -> Vec<crate::chest_loot::LootItem> {
        let rewards = crate::chest_loot::trial_spawner_eject(self.ominous, self.player_count(), seed);
        self.cooldown_remaining = TRIAL_SPAWNER_COOLDOWN_TICKS;
        self.spawned_count = 0;
        self.killed_count = 0;
        rewards
    }
}

/// Suspicious sand/gravel produced by brush archaeology. `brush_progress`
/// runs 0..=10; reaching 10 converts the block to normal sand/gravel and
/// ejects the hidden loot. Progress decays one stage per
/// `BRUSH_DECAY_INTERVAL_TICKS` ticks without a successful brush.
#[cfg(test)]
const BRUSH_PROGRESS_MAX: u8 = 10;
const BRUSH_DECAY_INTERVAL_TICKS: u32 = 20;
#[cfg(test)]
const BRUSH_SAND_LOOT: &[&str] = &[
    "pottery_sherd",
    "sniffer_egg",
    "disc_fragment_5",
    "bone",
    "emerald",
];
#[cfg(test)]
const BRUSH_GRAVEL_LOOT: &[&str] = &[
    "flint",
    "string",
    "leather",
    "disc_fragment_5",
    "emerald",
];

struct BrushableBlockState {
    /// Sand or gravel: only the brush oracle's loot table reads it, so the
    /// flag is carried in test builds alone.
    #[cfg(test)]
    gravel: bool,
    suspicious: bool,
    brush_progress: u8,
    idle_ticks: u32,
}

impl BrushableBlockState {
    fn new(_gravel: bool) -> Self {
        Self {
            #[cfg(test)]
            gravel: _gravel,
            suspicious: true,
            brush_progress: 0,
            idle_ticks: 0,
        }
    }

    /// One successful brush use. Returns the hidden loot item name when the
    /// tenth stage completes the block, converting it to normal sand/gravel.
    #[cfg(test)]
    fn brush(&mut self, loot_roll: f32) -> Option<&'static str> {
        if !self.suspicious {
            return None;
        }
        self.idle_ticks = 0;
        self.brush_progress = (self.brush_progress + 1).min(BRUSH_PROGRESS_MAX);
        if self.brush_progress < BRUSH_PROGRESS_MAX {
            return None;
        }
        self.suspicious = false;
        self.brush_progress = 0;
        Some(brush_loot_item(self.gravel, loot_roll))
    }

    /// Advance one tick of decay: every `BRUSH_DECAY_INTERVAL_TICKS` ticks
    /// without brushing removes one stage of progress.
    fn tick_decay(&mut self) {
        if !self.suspicious || self.brush_progress == 0 {
            self.idle_ticks = 0;
            return;
        }
        self.idle_ticks += 1;
        if self.idle_ticks >= BRUSH_DECAY_INTERVAL_TICKS {
            self.idle_ticks = 0;
            self.brush_progress -= 1;
        }
    }
}

#[cfg(test)]
fn brush_loot_item(gravel: bool, roll: f32) -> &'static str {
    let table = if gravel { BRUSH_GRAVEL_LOOT } else { BRUSH_SAND_LOOT };
    let roll = roll.clamp(0.0, 1.0 - f32::EPSILON);
    table[((roll * table.len() as f32) as usize).min(table.len() - 1)]
}

/// Copper oxidation stages, ordered Unaffected -> Exposed -> Weathered ->
/// Oxidized as weather exposure progresses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CopperOxidationStage {
    Unaffected,
    Exposed,
    Weathered,
    Oxidized,
}

impl CopperOxidationStage {
    /// Next stage toward full oxidation; None at Oxidized.
    fn next(self) -> Option<Self> {
        match self {
            Self::Unaffected => Some(Self::Exposed),
            Self::Exposed => Some(Self::Weathered),
            Self::Weathered => Some(Self::Oxidized),
            Self::Oxidized => None,
        }
    }

    /// Previous stage toward raw copper; None at Unaffected.
    fn prev(self) -> Option<Self> {
        match self {
            Self::Unaffected => None,
            Self::Exposed => Some(Self::Unaffected),
            Self::Weathered => Some(Self::Exposed),
            Self::Oxidized => Some(Self::Weathered),
        }
    }
}

/// Result of one axe scrape on a copper block.
#[cfg(test)]
enum CopperScrape {
    /// A waxed block lost its wax; oxidation stage is unchanged.
    RemovedWax,
    /// An unwaxed block stepped one oxidation stage back.
    Deoxidized(CopperOxidationStage),
    /// Raw unwaxed copper: nothing to remove.
    NoChange,
}

/// Chance per random tick that an unwaxed, non-oxidized copper block advances
/// one oxidation stage.
const COPPER_OXIDATION_TICK_CHANCE: f32 = 1.0 / 16.0;
/// Blocks within this Chebyshev distance of a lightning strike can de-oxidize
/// one stage; probability falls linearly to zero at the edge.
#[cfg(test)]
const COPPER_LIGHTNING_RADIUS: i32 = 10;

/// One copper-family block's oxidation state.
struct CopperBlockState {
    stage: CopperOxidationStage,
    waxed: bool,
}

impl CopperBlockState {
    #[cfg(test)]
    fn new(stage: CopperOxidationStage) -> Self {
        Self {
            stage,
            waxed: false,
        }
    }

    /// Honeycomb waxing. Freezes oxidation entirely while waxed. Returns false
    /// when the block is already waxed.
    #[cfg(test)]
    fn wax(&mut self) -> bool {
        if self.waxed {
            return false;
        }
        self.waxed = true;
        true
    }

    /// One axe scrape: on waxed copper it removes the wax; on unwaxed copper
    /// it steps oxidation back one stage.
    #[cfg(test)]
    fn scrape(&mut self) -> CopperScrape {
        if self.waxed {
            self.waxed = false;
            return CopperScrape::RemovedWax;
        }
        match self.stage.prev() {
            Some(stage) => {
                self.stage = stage;
                CopperScrape::Deoxidized(stage)
            }
            None => CopperScrape::NoChange,
        }
    }

    /// Random-tick oxidation advance. Waxed blocks and fully oxidized blocks
    /// never advance.
    fn oxidation_tick(&mut self, roll: f32) {
        if self.waxed || self.stage == CopperOxidationStage::Oxidized {
            return;
        }
        if roll < COPPER_OXIDATION_TICK_CHANCE {
            if let Some(next) = self.stage.next() {
                self.stage = next;
            }
        }
    }

    /// The block the lightning bolt directly struck: unwaxed copper loses all
    /// oxidation; waxed copper is unaffected.
    #[cfg(test)]
    fn lightning_strike(&mut self) {
        if !self.waxed {
            self.stage = CopperOxidationStage::Unaffected;
        }
    }

    /// A nearby unwaxed copper block steps back one oxidation stage with a
    /// probability that falls off with distance from the strike. Waxed and raw
    /// blocks never change. Returns whether the stage stepped back.
    #[cfg(test)]
    fn lightning_nearby_step_back(&mut self, distance: i32, roll: f32) -> bool {
        if self.waxed || self.stage == CopperOxidationStage::Unaffected {
            return false;
        }
        if roll >= copper_lightning_deoxidize_chance(distance) {
            return false;
        }
        if let Some(prev) = self.stage.prev() {
            self.stage = prev;
            return true;
        }
        false
    }
}

/// Probability that an unwaxed copper block `distance` blocks from a strike
/// de-oxidizes one stage: 1.0 adjacent, falling linearly to 0 at the radius.
#[cfg(test)]
fn copper_lightning_deoxidize_chance(distance: i32) -> f32 {
    if !(0..=COPPER_LIGHTNING_RADIUS).contains(&distance) {
        return 0.0;
    }
    1.0 - distance as f32 / (COPPER_LIGHTNING_RADIUS as f32 + 1.0)
}

// ---------- random-tick dispatch (oxidation, leaf/coral & brushable decay) ----------

/// How a weathering-copper family spells its stage names. `copper_block` is
/// the lone family whose weathered names drop the `_block` suffix
/// (`exposed_copper`, not `exposed_copper_block`); every other family keeps
/// its stem at all four stages.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CopperFamily {
    Block,
    Stem(&'static str),
}

/// Parse a weathering-copper block name (bare or `minecraft:`-namespaced)
/// into `(family, stage, waxed)`. Ores, `raw_copper_block` and names that are
/// not real 1.21.1 copper blocks — `copper`, `waxed_copper`,
/// `exposed_copper_block` — parse to None.
fn copper_parse(block_name: &str) -> Option<(CopperFamily, CopperOxidationStage, bool)> {
    let name = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    let (waxed, name) = match name.strip_prefix("waxed_") {
        Some(rest) => (true, rest),
        None => (false, name),
    };
    let (stage, stem) = [
        ("exposed_", CopperOxidationStage::Exposed),
        ("weathered_", CopperOxidationStage::Weathered),
        ("oxidized_", CopperOxidationStage::Oxidized),
    ]
    .into_iter()
    .find_map(|(prefix, stage)| name.strip_prefix(prefix).map(|stem| (stage, stem)))
    .unwrap_or((CopperOxidationStage::Unaffected, name));
    let family = match stem {
        "copper" if stage != CopperOxidationStage::Unaffected => CopperFamily::Block,
        "copper_block" if stage == CopperOxidationStage::Unaffected => CopperFamily::Block,
        _ => {
            if stem == "copper_block"
                || stem.starts_with("exposed_")
                || stem.starts_with("weathered_")
                || stem.starts_with("oxidized_")
            {
                return None;
            }
            let static_stem = megu_core::dye_and_items::tool_block_transform("honeycomb", stem)?
                .result_block?
                .strip_prefix("waxed_")?;
            CopperFamily::Stem(static_stem)
        }
    };
    Some((family, stage, waxed))
}

/// Reassemble a copper block name from family, stage and wax — the exact
/// inverse of `copper_parse` on every real weathering-copper name.
fn copper_block_name(family: CopperFamily, stage: CopperOxidationStage, waxed: bool) -> String {
    let prefix = match stage {
        CopperOxidationStage::Unaffected => "",
        CopperOxidationStage::Exposed => "exposed_",
        CopperOxidationStage::Weathered => "weathered_",
        CopperOxidationStage::Oxidized => "oxidized_",
    };
    let stem = match family {
        CopperFamily::Block if stage == CopperOxidationStage::Unaffected => "copper_block",
        CopperFamily::Block => "copper",
        CopperFamily::Stem(stem) => stem,
    };
    format!("{}{}{}", if waxed { "waxed_" } else { "" }, prefix, stem)
}

/// Vanilla `LightningBolt.clearCopperOnLightningStrike`: when lightning strikes
/// an unwaxed weathering-copper block (or a `lightning_rod` attached to one),
/// reset that block to `Unaffected` and perform `3 + rng.nextInt(3)` random
/// walks of `1..=8` steps, stepping nearby unwaxed oxidized copper back one
/// oxidation stage while preserving all blockstate properties.
pub(crate) fn clear_copper_on_lightning_strike(
    dim: DimId,
    strike_x: i32,
    strike_y: i32,
    strike_z: i32,
) {
    let Some(reg) = crate::block_registry::breg() else {
        return;
    };
    let struck = block_at_dim(dim, strike_x, strike_y, strike_z);
    let (ox, oy, oz) = if reg.name_of(struck) == "minecraft:lightning_rod" {
        match reg.get_prop(struck, "facing").as_deref() {
            Some("up") => (strike_x, strike_y - 1, strike_z),
            Some("down") => (strike_x, strike_y + 1, strike_z),
            Some("north") => (strike_x, strike_y, strike_z + 1),
            Some("south") => (strike_x, strike_y, strike_z - 1),
            Some("west") => (strike_x + 1, strike_y, strike_z),
            Some("east") => (strike_x - 1, strike_y, strike_z),
            _ => (strike_x, strike_y - 1, strike_z),
        }
    } else {
        (strike_x, strike_y, strike_z)
    };
    let origin_st = block_at_dim(dim, ox, oy, oz);
    let Some((family, stage, waxed)) = copper_parse(reg.name_of(origin_st)) else {
        return;
    };
    if waxed {
        return;
    }
    if stage != CopperOxidationStage::Unaffected {
        let clean_name = copper_block_name(family, CopperOxidationStage::Unaffected, false);
        let props = reg.properties_of(origin_st).unwrap_or_default();
        if let Some(clean_st) = reg.checked_state(&clean_name, &props) {
            set_block_dim(dim, ox, oy, oz, clean_st);
            note_block_update_dim(dim, ox, oy, oz, clean_st);
        }
    }
    let tries = 3 + world_rng::next_below(3);
    for _ in 0..tries {
        let mut cx = ox;
        let mut cy = oy;
        let mut cz = oz;
        let steps = 1 + world_rng::next_below(8);
        for _ in 0..steps {
            let mut found = None;
            let mut count = 0u32;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let (nx, ny, nz) = (cx + dx, cy + dy, cz + dz);
                        let nst = block_at_dim(dim, nx, ny, nz);
                        if let Some((nfam, nstage, nwaxed)) = copper_parse(reg.name_of(nst)) {
                            if !nwaxed && nstage.prev().is_some() {
                                count += 1;
                                if world_rng::next_below(count) == 0 {
                                    found = Some((nx, ny, nz, nst, nfam, nstage));
                                }
                            }
                        }
                    }
                }
            }
            let Some((nx, ny, nz, nst, nfam, nstage)) = found else {
                break;
            };
            if let Some(prev_stage) = nstage.prev() {
                let prev_name = copper_block_name(nfam, prev_stage, false);
                let props = reg.properties_of(nst).unwrap_or_default();
                if let Some(prev_st) = reg.checked_state(&prev_name, &props) {
                    set_block_dim(dim, nx, ny, nz, prev_st);
                    note_block_update_dim(dim, nx, ny, nz, prev_st);
                }
            }
            cx = nx;
            cy = ny;
            cz = nz;
        }
    }
}

/// Allocation-free membership check for the 20 living coral block names.
fn is_living_coral(block_name: &str) -> bool {
    let name = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    if name.starts_with("dead_") {
        return false;
    }
    let Some(rest) = ["tube", "brain", "bubble", "fire", "horn"]
        .into_iter()
        .find_map(|species| name.strip_prefix(species))
    else {
        return false;
    };
    matches!(rest, "_coral" | "_coral_block" | "_coral_fan" | "_coral_wall_fan")
}

/// The 20 living coral block names — five `tube`/`brain`/`bubble`/`fire`/
/// `horn` species across the solid block, plant, fan and wall-fan families —
/// map to their `dead_` twins. Anything else (including already-dead coral)
/// is None.
fn living_coral_dead_name(block_name: &str) -> Option<String> {
    let name = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    is_living_coral(name).then(|| format!("dead_{name}"))
}

/// `BaseCoralPlantTypeBlock.isInWater`: the cell is a water block or carries
/// `waterlogged=true`.
fn coral_cell_is_water(reg: &crate::block_registry::BReg, st: u32) -> bool {
    reg.name_of(st) == "minecraft:water"
        || reg.get_prop(st, "waterlogged").as_deref() == Some("true")
}

/// Vanilla `CoralBlock.scanForWater` (6 cardinal neighbors) and
/// `BaseCoralPlantTypeBlock.isInWater` (self cell or 4 horizontal neighbors).
fn coral_is_hydrated(
    reg: &crate::block_registry::BReg,
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    st: u32,
) -> bool {
    let live_name = reg
        .name_of(st)
        .strip_prefix("minecraft:")
        .unwrap_or_else(|| reg.name_of(st));
    let is_coral_block = live_name.ends_with("_coral_block");
    let offsets: &[(i32, i32, i32)] = if is_coral_block {
        &[
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ]
    } else {
        &[(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)]
    };
    (!is_coral_block && coral_cell_is_water(reg, st))
        || offsets.iter().any(|&(dx, dy, dz)| {
            coral_cell_is_water(reg, block_at_cached_dim(dim, x + dx, y + dy, z + dz))
        })
}

/// Suspicious-block brush state per position, keyed by dimension so a Nether
/// dig site's progress can never alias the Overworld's. Entries live only
/// while a brush left progress on the block; a settled or untouched block
/// drops its entry rather than growing the map.
type BrushableStates = Mutex<HashMap<(DimId, i32, i32, i32), BrushableBlockState>>;

fn brushable_tick_states() -> &'static BrushableStates {
    static STATES: OnceLock<BrushableStates> = OnceLock::new();
    STATES.get_or_init(Mutex::default)
}

/// What `player_mechanisms_random_block_tick` did with the sampled block.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RandomBlockTickOutcome {
    /// An unwaxed copper block advanced one oxidation stage; the new state is
    /// already written with the old state's properties preserved.
    CopperOxidized {
        from: CopperOxidationStage,
        to: CopperOxidationStage,
    },
    /// A non-persistent leaf at `distance=7` decayed to air; `dropped_item`
    /// reports whether the one-in-twenty loot drop also spawned.
    LeafDecayed { dropped_item: bool },
    /// A living coral found no water and became its dead variant.
    CoralDied,
    /// Idle suspicious sand/gravel shed one brush-progress stage.
    BrushProgressDecayed { remaining: u8 },
    /// The block belongs to a handled family but stayed unchanged this tick —
    /// waxed or fully oxidized copper, a surviving leaf or hydrated coral, an
    /// untouched or still-idle brushable.
    NoChange,
}

/// Random-tick dispatch for the block mechanics this file owns, ready to be
/// called from the shared random-tick pass. `block_name` (bare or
/// `minecraft:`-namespaced) selects the arm; each world-writing arm re-verifies
/// the live state before mutating, so a stale sample degrades to `NoChange`
/// instead of corrupting the cell. Every arm is dimension-scoped — nothing is
/// hardcoded to the Overworld.
///
/// Handled: `*_leaves` (delegates to `leaf_random_tick`), the 20 living coral
/// names (`CoralBlock`/`BaseCoralPlantTypeBlock` water scans), the
/// weathering-copper families (`WeatheringCopper.randomTick`), and
/// `suspicious_sand`/`suspicious_gravel` idle brush decay. Returns `None` for
/// every other block so the caller's own table keeps it.
pub(crate) fn player_mechanisms_random_block_tick(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    block_name: &str,
    rng: &mut impl FnMut() -> f32,
) -> Option<RandomBlockTickOutcome> {
    let name = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    if name == "suspicious_sand" || name == "suspicious_gravel" {
        let key = (dim, x, y, z);
        let mut states = brushable_tick_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = states
            .entry(key)
            .or_insert_with(|| BrushableBlockState::new(name == "suspicious_gravel"));
        let before = state.brush_progress;
        state.tick_decay();
        let progress = state.brush_progress;
        if progress == 0 && state.idle_ticks == 0 {
            states.remove(&key);
        }
        return Some(if progress < before {
            RandomBlockTickOutcome::BrushProgressDecayed { remaining: progress }
        } else {
            RandomBlockTickOutcome::NoChange
        });
    }
    if name.ends_with("_leaves") {
        let reg = crate::block_registry::breg()?;
        let st = block_at_cached_dim(dim, x, y, z);
        let live_name = reg
            .name_of(st)
            .strip_prefix("minecraft:")
            .unwrap_or_else(|| reg.name_of(st));
        if !live_name.ends_with("_leaves") {
            return Some(RandomBlockTickOutcome::NoChange);
        }
        let drops_before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        leaf_random_tick(reg, dim, x, y, z, st);
        if block_at_cached_dim(dim, x, y, z) == st {
            return Some(RandomBlockTickOutcome::NoChange);
        }
        let dropped_item = drops().lock().unwrap_or_else(|e| e.into_inner()).len() > drops_before;
        return Some(RandomBlockTickOutcome::LeafDecayed { dropped_item });
    }
    if is_living_coral(name) {
        let reg = crate::block_registry::breg()?;
        let st = block_at_cached_dim(dim, x, y, z);
        let live_name = reg
            .name_of(st)
            .strip_prefix("minecraft:")
            .unwrap_or_else(|| reg.name_of(st));
        let Some(dead_name) = living_coral_dead_name(live_name) else {
            return Some(RandomBlockTickOutcome::NoChange);
        };
        if coral_is_hydrated(reg, dim, x, y, z, st) {
            return Some(RandomBlockTickOutcome::NoChange);
        }
        let props = reg.properties_of(st).unwrap_or_default();
        let dead_st = reg.checked_state(&dead_name, &props)?;
        set_block_dim(dim, x, y, z, dead_st);
        note_block_update_dim(dim, x, y, z, dead_st);
        return Some(RandomBlockTickOutcome::CoralDied);
    }
    if copper_parse(name).is_some() {
        let reg = crate::block_registry::breg()?;
        let st = block_at_cached_dim(dim, x, y, z);
        let live_name = reg
            .name_of(st)
            .strip_prefix("minecraft:")
            .unwrap_or_else(|| reg.name_of(st));
        // The live state is authoritative for the write: parse its stage so a
        // stale `block_name` cannot rewind a more-oxidized block.
        let Some((family, stage, waxed)) = copper_parse(live_name) else {
            return Some(RandomBlockTickOutcome::NoChange);
        };
        let mut copper = CopperBlockState { stage, waxed };
        copper.oxidation_tick(rng());
        if copper.stage == stage {
            return Some(RandomBlockTickOutcome::NoChange);
        }
        let new_name = copper_block_name(family, copper.stage, waxed);
        let props = reg.properties_of(st).unwrap_or_default();
        let new_st = reg.checked_state(&new_name, &props)?;
        set_block_dim(dim, x, y, z, new_st);
        note_block_update_dim(dim, x, y, z, new_st);
        return Some(RandomBlockTickOutcome::CopperOxidized {
            from: stage,
            to: copper.stage,
        });
    }
    None
}

#[cfg(test)]
mod vanilla_trials_tests {
    use super::*;

    fn uuid(seed: u8) -> [u8; 16] {
        let mut id = [0u8; 16];
        id[0] = seed;
        id[15] = seed.wrapping_mul(7);
        id
    }

    #[test]
    fn vanilla_trials_spawner_scales_with_detected_players_and_ominous() {
        let mut spawner = TrialSpawnerState::new();
        assert_eq!(spawner.total_mobs_for_players(1), TRIAL_SPAWNER_BASE_MOBS);
        assert_eq!(
            spawner.total_mobs_for_players(3),
            TRIAL_SPAWNER_BASE_MOBS + 2 * TRIAL_SPAWNER_MOBS_PER_EXTRA_PLAYER
        );
        assert_eq!(
            spawner.simultaneous_mobs_for_players(1),
            TRIAL_SPAWNER_BASE_SIMULTANEOUS
        );
        assert_eq!(
            spawner.simultaneous_mobs_for_players(3),
            TRIAL_SPAWNER_BASE_SIMULTANEOUS + 2 * TRIAL_SPAWNER_SIMULTANEOUS_PER_EXTRA_PLAYER
        );

        spawner.detect_player(false);
        assert_eq!(spawner.player_count(), 1);
        assert_eq!(spawner.total_mobs(), TRIAL_SPAWNER_BASE_MOBS);

        spawner.detect_player(false);
        spawner.detect_player(false);
        assert_eq!(spawner.player_count(), 3);
        assert_eq!(
            spawner.total_mobs(),
            TRIAL_SPAWNER_BASE_MOBS + 2 * TRIAL_SPAWNER_MOBS_PER_EXTRA_PLAYER
        );

        // A Trial Omen carrier flips the trial ominous, which the eject path
        // reads (`finish_wave` rolls the ominous tables) without reshaping the
        // wave: the wave shape is the structure's `ominous_config`, not a
        // constant this file may invent.
        spawner.detect_player(true);
        assert_eq!(
            spawner.total_mobs(),
            TRIAL_SPAWNER_BASE_MOBS + 3 * TRIAL_SPAWNER_MOBS_PER_EXTRA_PLAYER
        );
        assert_eq!(
            spawner.simultaneous_mobs(),
            TRIAL_SPAWNER_BASE_SIMULTANEOUS + 3 * TRIAL_SPAWNER_SIMULTANEOUS_PER_EXTRA_PLAYER
        );

        // The live detection snapshot replaces the count, so a scan that sees
        // nobody clears the wave the way `TrialSpawnerData.reset` does.
        spawner.observe_players(0, false);
        assert_eq!(spawner.player_count(), 0);
    }

    #[test]
    #[cfg(megu_vanilla_data)]
    fn vanilla_trials_spawner_wave_lifecycle_and_cooldown() {
        let mut spawner = TrialSpawnerState::new();
        spawner.detect_player(false);
        spawner.detect_player(false);
        let total = spawner.total_mobs();
        let simultaneous = spawner.simultaneous_mobs();

        // Spawn up to the simultaneous cap.
        let first = spawner.mobs_to_spawn();
        assert_eq!(first, simultaneous);
        spawner.record_spawned(first);
        assert_eq!(spawner.mobs_to_spawn(), 0);
        assert!(!spawner.wave_complete());

        // Kill everything spawned so far; more mobs become spawnable.
        spawner.record_killed(first);
        assert_eq!(spawner.mobs_to_spawn(), simultaneous.min(total - first));
        spawner.record_spawned(spawner.mobs_to_spawn());
        spawner.record_killed(spawner.spawned_count);
        // Drain the remaining waves until the whole wave is dead.
        while spawner.spawned_count < total {
            let n = spawner.mobs_to_spawn();
            assert!(n > 0);
            spawner.record_spawned(n);
            spawner.record_killed(n);
        }
        assert!(spawner.wave_complete());

        // The eject hands the wave to the loot engine and starts the cooldown.
        let rewards = spawner.finish_wave(17);
        assert_eq!(spawner.cooldown_remaining(), TRIAL_SPAWNER_COOLDOWN_TICKS);
        assert_eq!(spawner.cooldown_remaining(), 36_000);
        assert_eq!(spawner.mobs_to_spawn(), 0);
        assert_eq!(
            rewards.len(),
            2,
            "one eject per detected player out of `loot_tables_to_eject`"
        );

        // Cooldown ticks down one per tick and re-arms spawning.
        for _ in 1..TRIAL_SPAWNER_COOLDOWN_TICKS {
            spawner.tick();
        }
        assert_eq!(spawner.cooldown_remaining(), 1);
        spawner.tick();
        assert_eq!(spawner.cooldown_remaining(), 0);
        assert!(spawner.mobs_to_spawn() > 0);
    }

    /// The wave eject is the mounted spawner table, not a list in this file:
    /// every ejected stack is an item the pack's own
    /// `spawners/trial_chamber/{key,consumables}` pools name.
    #[test]
    fn vanilla_trials_spawner_wave_ejects_the_mounted_spawner_tables() {
        let _guard = crate::world_guard();
        let (Some(key_table), Some(consumables)) = (
            crate::chest_loot::loot_table_body_json("minecraft:spawners/trial_chamber/key"),
            crate::chest_loot::loot_table_body_json("minecraft:spawners/trial_chamber/consumables"),
        ) else {
            // No mounted 1.21.1 pack: `trial_spawner_eject` fails closed and the
            // sibling chest_loot test pins the same contract.
            return;
        };
        let mut spawner = TrialSpawnerState::new();
        spawner.detect_player(false);
        spawner.detect_player(false);
        let rewards = spawner.finish_wave(424_242);
        assert_eq!(rewards.len(), 2);
        for item in &rewards {
            let id = format!("\"{}\"", item.item);
            assert!(
                key_table.contains(&id) || consumables.contains(&id),
                "`{}` is not in either eject table",
                item.item
            );
        }
    }

    #[test]
    fn vanilla_trials_vault_one_time_unlock_and_key_matching() {
        let _guard = crate::world_guard();
        let mut vault = crate::chest_loot::TrialVaultState::new(false);
        let reward = vault
            .unlock_and_roll(uuid(1), "trial_key", 3)
            .expect("a matching key unlocks");
        // A checkout with no mounted 1.21.1 pack unlocks and rolls nothing;
        // the stack list is the mounted table's own content.
        let mounted = crate::chest_loot::loot_table_body_json(
            crate::chest_loot::trial_vault_reward_table(false),
        )
        .is_some();
        assert_eq!(reward.is_empty(), !mounted, "the reward table rolls a pool");
        assert!(vault.is_rewarded(uuid(1)));

        // Same player cannot unlock twice, and the refusal does not roll.
        assert!(vault.unlock_and_roll(uuid(1), "trial_key", 4).is_none());
        assert!(!vault.can_unlock_for(uuid(1), "trial_key"));

        // Wrong key is refused and does not consume or record.
        assert!(vault.unlock_and_roll(uuid(2), "ominous_trial_key", 5).is_none());
        assert!(!vault.is_rewarded(uuid(2)));

        // A second player is still eligible.
        assert!(vault.unlock_and_roll(uuid(2), "minecraft:trial_key", 6).is_some());
        assert!(vault.is_rewarded(uuid(2)));

        // Ominous vaults demand the ominous key and roll `reward_ominous`.
        let mut ominous = crate::chest_loot::TrialVaultState::new(true);
        assert!(ominous.unlock_and_roll(uuid(3), "trial_key", 7).is_none());
        assert!(ominous
            .unlock_and_roll(uuid(3), "ominous_trial_key", 8)
            .is_some());
        assert_eq!(
            crate::chest_loot::trial_vault_reward_table(true),
            "minecraft:chests/trial_chambers/reward_ominous"
        );
        assert!(ominous.is_rewarded(uuid(3)));
    }

    #[test]
    fn vanilla_trials_brush_archaeology_progress_decay_and_completion() {
        let mut sand = BrushableBlockState::new(false);
        for _ in 0..BRUSH_PROGRESS_MAX - 1 {
            assert_eq!(sand.brush(0.0), None);
        }
        assert_eq!(sand.brush_progress, 9);
        let drop = sand.brush(0.0).expect("tenth brush completes");
        assert_eq!(drop, BRUSH_SAND_LOOT[0]);
        assert!(!sand.suspicious);
        assert_eq!(sand.brush_progress, 0);
        // A completed block brushes to nothing.
        assert_eq!(sand.brush(0.0), None);

        // Gravel uses its own table.
        let mut gravel = BrushableBlockState::new(true);
        for _ in 0..BRUSH_PROGRESS_MAX {
            if let Some(item) = gravel.brush(0.99) {
                assert_eq!(item, "emerald");
            }
        }
        assert!(!gravel.suspicious);

        // Progress decays one stage per interval of idle ticks.
        let mut decaying = BrushableBlockState::new(false);
        for _ in 0..5 {
            decaying.brush(0.0);
        }
        assert_eq!(decaying.brush_progress, 5);
        for _ in 0..BRUSH_DECAY_INTERVAL_TICKS {
            decaying.tick_decay();
        }
        assert_eq!(decaying.brush_progress, 4);
        // Brushing resets the idle counter.
        decaying.brush(0.0);
        for _ in 0..BRUSH_DECAY_INTERVAL_TICKS - 1 {
            decaying.tick_decay();
        }
        assert_eq!(decaying.brush_progress, 5);
        // And a full decay never goes below zero.
        while decaying.brush_progress > 0 {
            for _ in 0..BRUSH_DECAY_INTERVAL_TICKS {
                decaying.tick_decay();
            }
        }
        assert_eq!(decaying.brush_progress, 0);
        for _ in 0..BRUSH_DECAY_INTERVAL_TICKS * 3 {
            decaying.tick_decay();
        }
        assert_eq!(decaying.brush_progress, 0);
    }

    #[test]
    fn vanilla_trials_copper_wax_scrape_oxidize_and_lightning() {
        use CopperOxidationStage::*;

        let mut copper = CopperBlockState::new(Unaffected);
        // Random ticks advance one stage at a time.
        copper.oxidation_tick(0.0);
        assert_eq!(copper.stage, Exposed);
        copper.oxidation_tick(0.5);
        assert_eq!(copper.stage, Exposed);
        copper.oxidation_tick(0.0);
        assert_eq!(copper.stage, Weathered);
        copper.oxidation_tick(0.0);
        assert_eq!(copper.stage, Oxidized);
        copper.oxidation_tick(0.0);
        assert_eq!(copper.stage, Oxidized);

        // Axe scrape steps unwaxed oxidation back one stage.
        assert!(matches!(copper.scrape(), CopperScrape::Deoxidized(Weathered)));
        assert_eq!(copper.stage, Weathered);
        assert!(!copper.waxed);

        // Honeycomb waxes and freezes oxidation.
        assert!(copper.wax());
        assert!(copper.waxed);
        assert!(!copper.wax());
        copper.oxidation_tick(0.0);
        assert_eq!(copper.stage, Weathered);

        // Scraping waxed copper removes the wax first, stage unchanged.
        assert!(matches!(copper.scrape(), CopperScrape::RemovedWax));
        assert!(!copper.waxed);
        assert_eq!(copper.stage, Weathered);

        // Raw unwaxed copper has nothing to scrape.
        let mut raw = CopperBlockState::new(Unaffected);
        assert!(matches!(raw.scrape(), CopperScrape::NoChange));

        // Lightning clears the struck block fully.
        copper.stage = Oxidized;
        copper.lightning_strike();
        assert_eq!(copper.stage, Unaffected);

        // Nearby unwaxed copper steps back with distance-scaled chance.
        let mut nearby = CopperBlockState::new(Oxidized);
        assert!(copper_lightning_deoxidize_chance(0) > copper_lightning_deoxidize_chance(5));
        assert_eq!(copper_lightning_deoxidize_chance(COPPER_LIGHTNING_RADIUS + 1), 0.0);
        assert!(nearby.lightning_nearby_step_back(2, 0.0));
        assert_eq!(nearby.stage, Weathered);
        assert!(!nearby.lightning_nearby_step_back(2, 1.0));
        assert_eq!(nearby.stage, Weathered);
        // Waxed and raw blocks are immune.
        let mut waxed = CopperBlockState::new(Oxidized);
        waxed.wax();
        assert!(!waxed.lightning_nearby_step_back(0, 0.0));
        assert_eq!(waxed.stage, Oxidized);
        let mut raw = CopperBlockState::new(Unaffected);
        assert!(!raw.lightning_nearby_step_back(0, 0.0));
        // Lightning does not unwax either.
        waxed.lightning_strike();
        assert!(waxed.waxed);
        assert_eq!(waxed.stage, Oxidized);
    }
}

#[cfg(test)]
mod player_mechanisms_random_tick_tests {
    use super::*;
    use CopperOxidationStage::*;

    /// `adjustSpawnLocation` walks `(start + 17 * i) % area` over the whole
    /// square once for a coprime area, and `area - 1` steps for a small one.
    #[test]
    fn spawn_scatter_walks_the_vanilla_coprime_permutation() {
        let cells: Vec<_> = spawn_scatter_offsets(10, 5).collect();
        assert_eq!(cells.len(), 21 * 21);
        assert_eq!(cells[0], (5 - 10, -10));
        assert_eq!(cells[1], ((5 + 17) % 21 - 10, (5 + 17) / 21 - 10));
        let unique: std::collections::HashSet<_> = cells.iter().copied().collect();
        assert_eq!(unique.len(), 21 * 21, "17 is coprime with 441");
        let small: Vec<_> = spawn_scatter_offsets(1, 0).collect();
        assert_eq!(small[..3], [(-1, -1), (1, 1), (0, 1)]);
    }

    #[test]
    fn copper_names_parse_and_emit_all_real_weathering_blocks() {
        let stems = [
            "copper",
            "chiseled_copper",
            "cut_copper",
            "cut_copper_slab",
            "cut_copper_stairs",
            "copper_bulb",
            "copper_door",
            "copper_grate",
            "copper_trapdoor",
        ];
        for stem in stems {
            let unaffected_name = if stem == "copper" { "copper_block" } else { stem };
            for (i, prefix) in ["", "exposed_", "weathered_", "oxidized_"].iter().enumerate() {
                let stage = [Unaffected, Exposed, Weathered, Oxidized][i];
                for waxed in [false, true] {
                    let name = format!(
                        "{}{}{}",
                        if waxed { "waxed_" } else { "" },
                        prefix,
                        if prefix.is_empty() { unaffected_name } else { stem }
                    );
                    let (family, parsed_stage, parsed_waxed) = copper_parse(&name)
                        .unwrap_or_else(|| panic!("{name} must parse"));
                    assert_eq!((parsed_stage, parsed_waxed), (stage, waxed), "{name}");
                    assert_eq!(copper_block_name(family, parsed_stage, parsed_waxed), name);
                    assert_eq!(
                        copper_parse(&format!("minecraft:{name}")),
                        copper_parse(&name),
                        "namespaced spellings parse identically"
                    );
                }
            }
        }
        // Ores, raw blocks, items and impossible spellings never parse.
        for name in [
            "copper",
            "waxed_copper",
            "exposed_copper_block",
            "copper_ore",
            "deepslate_copper_ore",
            "raw_copper_block",
            "copper_ingot",
            "waxed_waxed_copper",
            "iron_block",
            "",
        ] {
            assert_eq!(copper_parse(name), None, "{name}");
        }
    }

    #[test]
    fn living_coral_names_map_to_dead_twins_only() {
        for species in ["tube", "brain", "bubble", "fire", "horn"] {
            for suffix in ["_coral", "_coral_block", "_coral_fan", "_coral_wall_fan"] {
                let name = format!("{species}{suffix}");
                assert_eq!(
                    living_coral_dead_name(&name).as_deref(),
                    Some(format!("dead_{name}").as_str()),
                    "{name}"
                );
                assert_eq!(
                    living_coral_dead_name(&format!("dead_{name}")),
                    None,
                    "dead coral stays dead"
                );
            }
        }
        for name in ["coral", "coral_block", "dead_tube_coral_block", "sea_pickle", "stone", ""] {
            assert_eq!(living_coral_dead_name(name), None, "{name}");
        }
    }

    #[test]
    fn brushable_dispatch_ticks_decay_and_keeps_the_map_to_live_entries() {
        if crate::test_support::isolated_world_test() {
            return;
        }
    let _guard = crate::world_guard();

        let key = (DimId::Nether, 8, 40, -3);
        {
            let mut states = brushable_tick_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut state = BrushableBlockState::new(true);
            for _ in 0..3 {
                state.brush(0.0);
            }
            states.insert(key, state);
        }
        let mut rng = || 0.5f32;
        // Before the interval completes the arm runs the tick but changes
        // nothing observable.
        for _ in 0..BRUSH_DECAY_INTERVAL_TICKS - 1 {
            assert_eq!(
                player_mechanisms_random_block_tick(
                    DimId::Nether, 8, 40, -3, "suspicious_gravel", &mut rng
                ),
                Some(RandomBlockTickOutcome::NoChange)
            );
        }
        assert_eq!(
            player_mechanisms_random_block_tick(
                DimId::Nether, 8, 40, -3, "suspicious_gravel", &mut rng
            ),
            Some(RandomBlockTickOutcome::BrushProgressDecayed { remaining: 2 }),
            "the dispatched tick_decay sheds one stage per interval"
        );
        // The entry is dimension-keyed: the same cell in another dimension is
        // a fresh, unsettled block.
        assert_eq!(
            player_mechanisms_random_block_tick(
                DimId::Overworld, 8, 40, -3, "suspicious_gravel", &mut rng
            ),
            Some(RandomBlockTickOutcome::NoChange)
        );
        // Drain the remaining progress; the map entry frees itself at zero.
        for _ in 0..BRUSH_DECAY_INTERVAL_TICKS * 2 {
            player_mechanisms_random_block_tick(
                DimId::Nether, 8, 40, -3, "suspicious_gravel", &mut rng,
            );
        }
        assert!(!brushable_tick_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&key));
        assert!(!brushable_tick_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(DimId::Overworld, 8, 40, -3)));
        // Unhandled block names pass through to the caller's table.
        assert_eq!(
            player_mechanisms_random_block_tick(DimId::Nether, 0, 0, 0, "stone", &mut rng),
            None
        );
    }
}
